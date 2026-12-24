use std::{
  fmt,
  fs::{File, TryLockError},
  hash::Hasher,
  time::{SystemTime, UNIX_EPOCH},
};

use either::Either;
use itertools::Itertools;
use rayon::iter::{IndexedParallelIterator, IntoParallelIterator, ParallelIterator};
use rspack_error::{Error, Result, error_bail};
use rspack_paths::{Utf8Component, Utf8Path, Utf8PathBuf};
use turbo_persistence::{
  CompactConfig, DbConfig, Entry, EntryValue, KeyBase, MetaFileEntryInfo, MetaFileInfo,
  ParallelScheduler, QueryKey, SerialScheduler, StaticSortedFileMetaData, StoreKey,
  TurboPersistence, shard::ShardBits, static_sorted_file::StaticSortedFileIter,
};

use crate::cache::{
  CacheKey,
  db::{CompactionMode, DatabaseFamily, DatabaseValue, DatabaseWrite},
  file_cache_strategy::WriteBatch,
};

const LOCK_DIRECTORY: &str = "_locks";
const STALE_DIRECTORY: &str = "_stale";

#[derive(Clone, Copy, Default)]
struct RayonParallelScheduler;

impl RayonParallelScheduler {
  fn should_run_serially(self, len: usize) -> bool {
    len <= 1 || self.parallelism() <= 1
  }
}

impl ParallelScheduler for RayonParallelScheduler {
  fn parallelism(&self) -> usize {
    rayon::current_num_threads()
  }

  fn spawn_blocking(&self, _f: impl FnOnce() + Send + 'static) {}

  fn parallel_for_each<T>(&self, items: &[T], f: impl Fn(&T) + Send + Sync)
  where
    T: Sync,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.parallel_for_each(items, f);
    }
    items.into_par_iter().for_each(f);
  }

  fn try_parallel_for_each<'l, T, E>(
    &self,
    items: &'l [T],
    f: impl (Fn(&'l T) -> Result<(), E>) + Send + Sync,
  ) -> Result<(), E>
  where
    T: Sync,
    E: Send + 'static,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.try_parallel_for_each(items, f);
    }
    items.into_par_iter().try_for_each(f)
  }

  fn try_parallel_for_each_mut<'l, T, E>(
    &self,
    items: &'l mut [T],
    f: impl (Fn(&'l mut T) -> Result<(), E>) + Send + Sync,
  ) -> Result<(), E>
  where
    T: Send + Sync,
    E: Send + 'static,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.try_parallel_for_each_mut(items, f);
    }
    items.into_par_iter().try_for_each(f)
  }

  fn try_parallel_for_each_task_mut<T, E>(
    &self,
    items: &mut [T],
    f: impl (Fn(&mut T) -> Result<(), E>) + Send + Sync,
  ) -> Result<(), E>
  where
    T: Send + Sync,
    E: Send + 'static,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.try_parallel_for_each_task_mut(items, f);
    }
    items.into_par_iter().with_max_len(1).try_for_each(f)
  }

  fn try_parallel_for_each_owned<T, E>(
    &self,
    items: Vec<T>,
    f: impl (Fn(T) -> Result<(), E>) + Send + Sync,
  ) -> Result<(), E>
  where
    T: Send + Sync,
    E: Send + 'static,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.try_parallel_for_each_owned(items, f);
    }
    items.into_par_iter().try_for_each(f)
  }

  fn parallel_map_collect<'l, Item, PerItemResult, Output>(
    &self,
    items: &'l [Item],
    f: impl Fn(&'l Item) -> PerItemResult + Send + Sync,
  ) -> Output
  where
    Item: Sync,
    PerItemResult: Send + Sync + 'l,
    Output: FromIterator<PerItemResult>,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.parallel_map_collect(items, f);
    }
    items
      .into_par_iter()
      .map(f)
      .collect_vec_list()
      .into_iter()
      .flatten()
      .collect()
  }

  fn parallel_map_collect_owned<Item, PerItemResult, Output>(
    &self,
    items: Vec<Item>,
    f: impl Fn(Item) -> PerItemResult + Send + Sync,
  ) -> Output
  where
    Item: Send + Sync,
    PerItemResult: Send + Sync,
    Output: FromIterator<PerItemResult>,
  {
    if self.should_run_serially(items.len()) {
      return SerialScheduler.parallel_map_collect_owned(items, f);
    }
    items
      .into_par_iter()
      .map(f)
      .collect_vec_list()
      .into_iter()
      .flatten()
      .collect()
  }
}

type Inner = TurboPersistence<RayonParallelScheduler, { DatabaseFamily::COUNT }>;

impl KeyBase for CacheKey {
  fn len(&self) -> usize {
    self.as_bytes().len()
  }

  fn hash<H: Hasher>(&self, state: &mut H) {
    state.write(self.as_bytes());
  }
}

impl QueryKey for CacheKey {
  fn cmp(&self, key: &[u8]) -> std::cmp::Ordering {
    self.as_bytes().cmp(key)
  }

  fn eq(&self, key: &[u8]) -> bool {
    self.as_bytes() == key
  }
}

impl StoreKey for CacheKey {
  fn as_slice(&self) -> &[u8] {
    self.as_bytes()
  }
}

pub struct TurboDatabase {
  inner: Option<Inner>,
  base_path: Utf8PathBuf,
  path: Utf8PathBuf,
  readonly: bool,
  // Keep the lock across reset and release it only after the database is dropped.
  _lock: File,
}

// The pinned nightly emits duplicate drop symbols when creating a reflection
// vtable for Inner's unevaluated const argument. Avoid that vtable while keeping
// the other fields visible; this backend's nested allocations remain unobserved.
#[cfg(allocative)]
impl rspack_allocative::Allocative for TurboDatabase {
  fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
    let mut visitor = visitor.enter_self(self);
    visitor.visit_field_with(
      rspack_allocative::ident_key!(inner),
      std::mem::size_of_val(&self.inner),
      |visitor| visitor.visit_opaque(&self.inner),
    );
    visitor.visit_field(rspack_allocative::ident_key!(base_path), &self.base_path);
    visitor.visit_field(rspack_allocative::ident_key!(path), &self.path);
    visitor.visit_field(rspack_allocative::ident_key!(readonly), &self.readonly);
    visitor.visit_field_with(
      rspack_allocative::ident_key!(_lock),
      std::mem::size_of_val(&self._lock),
      |visitor| visitor.visit_opaque(&self._lock),
    );
    visitor.exit();
  }
}

impl fmt::Debug for TurboDatabase {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter
      .debug_struct("TurboDatabase")
      .field("base_path", &self.base_path)
      .field("path", &self.path)
      .field("readonly", &self.readonly)
      .finish_non_exhaustive()
  }
}

impl TurboDatabase {
  pub fn new(
    base_path: Utf8PathBuf,
    path: &Utf8Path,
    readonly: bool,
  ) -> Result<Self, TryLockError> {
    // Lock and reopen the same target even when reset moves it to _stale.
    // Renaming the link itself would leave the new database unprotected.
    let path = if path.is_symlink() {
      path.canonicalize_utf8().map_err(TryLockError::Error)?
    } else {
      path.to_owned()
    };
    let lock = open_lock_file(&path, readonly).map_err(TryLockError::Error)?;
    if readonly {
      lock.try_lock_shared()?;
    } else {
      lock.try_lock()?;
    }
    Ok(Self {
      inner: None,
      base_path,
      path,
      readonly,
      _lock: lock,
    })
  }

  pub fn open(&mut self) -> Result<()> {
    let config = database_config();
    let path = self.path.as_std_path().to_path_buf();
    let inner = if self.readonly {
      Inner::open_read_only_with_config(path, config)
    } else {
      Inner::open_with_config(path, config)
    }
    .map_err(|error| {
      Error::from(error).wrap_err(format!("Open cache database from {} failed", self.path))
    })?;
    self.inner = Some(inner);
    Ok(())
  }

  pub fn get(&self, family: DatabaseFamily, key: &CacheKey) -> Result<Option<DatabaseValue>> {
    let Some(inner) = &self.inner else {
      return Ok(None);
    };
    Ok(inner.get(family.index(), &key)?)
  }

  pub fn is_empty(&self) -> bool {
    self.inner.as_ref().is_none_or(Inner::is_empty)
  }

  pub fn cache_keys(&self) -> Result<CacheKeys<'_>> {
    let metas = self.inner.as_ref().expect("database is open").meta_info()?;
    Ok(CacheKeys::new(&self.path, metas))
  }

  pub fn write_batch(&self, entries: WriteBatch<'_>) -> Result<usize> {
    let Some(inner) = &self.inner else {
      return Ok(0);
    };
    let batch = inner.write_batch::<CacheKey>()?;
    let apply = |count, change: Result<DatabaseWrite>| -> Result<usize> {
      match change? {
        DatabaseWrite::Put(family, key, value) => {
          batch.put(family.index() as u32, key, value.into())?
        }
        DatabaseWrite::Delete(family, key) => batch.delete(family.index() as u32, key)?,
      }
      Ok(count + 1)
    };
    let writes_len = if RayonParallelScheduler.parallelism() <= 1 {
      entries.into_iter().try_fold(0, apply)?
    } else {
      entries
        .into_par_iter()
        .try_fold(|| 0, apply)
        .try_reduce(|| 0, |a, b| Ok(a + b))?
    };
    if writes_len > 0 {
      inner.commit_write_batch(batch)?;
    }
    Ok(writes_len)
  }

  pub fn compact(&self, mode: CompactionMode) -> Result<bool> {
    let Some(inner) = &self.inner else {
      return Ok(false);
    };
    if self.readonly || inner.is_empty() {
      return Ok(false);
    }
    Ok(inner.compact(&compact_config(mode))?.is_some())
  }

  pub fn has_unrecoverable_write_error(&self) -> bool {
    self
      .inner
      .as_ref()
      .is_some_and(Inner::has_unrecoverable_write_error)
  }

  pub fn reset(&mut self) -> Result<()> {
    if self.inner.is_some() {
      self.shutdown();
      if self.readonly {
        return Ok(());
      }
    } else if self.readonly {
      error_bail!("cannot reset cache database in readonly mode");
    }

    if !self.path.is_dir() {
      error_bail!("cache path {} is not a directory", self.path);
    }
    if !is_strict_subpath(&self.base_path, &self.path) {
      error_bail!(
        "cache path {} is outside storage directory {}",
        self.path,
        self.base_path
      );
    }

    move_to_stale(&self.base_path, &self.path)?;
    self.open()
  }

  pub fn cleanup_stale(&self) -> Result<()> {
    let stale_directory = stale_directory(&self.base_path);
    match std::fs::remove_dir_all(&stale_directory) {
      Ok(()) => Ok(()),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(error) => Err(Error::from(error).wrap_err(format!(
        "Failed to remove stale cache directory {stale_directory}"
      ))),
    }
  }

  pub fn shutdown(&mut self) {
    if let Some(inner) = self.inner.take() {
      inner.clear_cache();
      inner.shutdown();
    }
  }
}

fn open_lock_file(path: &Utf8Path, readonly: bool) -> std::io::Result<File> {
  // Keep locks separate from database names and stable across moves to _stale.
  // Never unlink a lock file: another process may already have it open.
  let Some(name) = path
    .file_name()
    .filter(|name| !name.eq_ignore_ascii_case(LOCK_DIRECTORY))
  else {
    return Err(std::io::Error::new(
      std::io::ErrorKind::InvalidInput,
      format!("Invalid cache database location: {path}"),
    ));
  };
  let lock_dir = path.with_file_name(LOCK_DIRECTORY);
  let lock_path = lock_dir.join(name);
  if readonly {
    return File::open(lock_path);
  }
  std::fs::create_dir_all(lock_dir)?;
  File::options()
    .read(true)
    .write(true)
    .create(true)
    .truncate(false)
    .open(lock_path)
}

fn is_strict_subpath(base_path: &Utf8Path, path: &Utf8Path) -> bool {
  let (Ok(base_path), Ok(path)) = (base_path.canonicalize_utf8(), path.canonicalize_utf8()) else {
    return false;
  };
  path
    .strip_prefix(&base_path)
    .ok()
    .and_then(|relative| relative.components().next())
    .is_some_and(|first| matches!(first, Utf8Component::Normal(name) if name != STALE_DIRECTORY))
}

fn move_to_stale(base_path: &Utf8Path, path: &Utf8Path) -> Result<()> {
  let Some(file_name) = path.file_name() else {
    error_bail!("Persistent cache path has no directory name: {path}");
  };
  let stale_directory = stale_directory(base_path);
  std::fs::create_dir_all(&stale_directory).map_err(|error| {
    Error::from(error).wrap_err(format!(
      "Failed to create stale cache directory {stale_directory}"
    ))
  })?;
  let timestamp = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos();
  let stale_path = stale_directory.join(format!("{file_name}-{}-{timestamp}", std::process::id()));
  std::fs::rename(path, &stale_path).map_err(|error| {
    Error::from(error).wrap_err(format!(
      "Failed to move invalid persistent cache database {path} to {stale_path}"
    ))
  })?;
  Ok(())
}

fn stale_directory(base_path: &Utf8Path) -> Utf8PathBuf {
  base_path.join(STALE_DIRECTORY)
}

/// A snapshot of the cache files to scan.
pub struct CacheKeys<'a> {
  path: &'a Utf8Path,
  metas: Vec<MetaFileInfo>,
  bits: ShardBits,
}

type SstEntryResult = <StaticSortedFileIter as Iterator>::Item;

impl<'a> CacheKeys<'a> {
  fn new(path: &'a Utf8Path, mut metas: Vec<MetaFileInfo>) -> Self {
    metas.retain(|meta| meta.family == DatabaseFamily::Cache.index() as u32);
    // Older SSTs may use fewer shard bits. A common prefix keeps each file in one scan.
    let bits = metas
      .iter()
      .map(|meta| meta.shard_bits)
      .min()
      .unwrap_or_default()
      .min(rayon::current_num_threads().next_power_of_two().ilog2() as u8);
    Self {
      path,
      metas,
      bits: ShardBits::new(bits),
    }
  }

  pub fn into_iter(
    self,
    matches: impl Fn(u64) -> bool + Copy,
  ) -> impl Iterator<Item = Result<CacheKey>> {
    (0..self.bits.count()).flat_map(move |shard| self.scan_shard(shard, matches))
  }

  pub fn into_par_iter(
    self,
    matches: impl Fn(u64) -> bool + Copy + Send + Sync,
  ) -> impl ParallelIterator<Item = Result<CacheKey>> {
    (0..self.bits.count())
      .into_par_iter()
      .flat_map_iter(move |shard| self.scan_shard(shard, matches))
  }

  fn open_sst(&self, file: &MetaFileEntryInfo) -> impl Iterator<Item = SstEntryResult> + use<> {
    let path = self.path.as_std_path();
    let config = database_config().family_configs[DatabaseFamily::Cache.index()];
    let meta = StaticSortedFileMetaData {
      sequence_number: file.sequence_number,
      block_count: file.block_count,
    };
    match StaticSortedFileIter::open(path, meta, config.compression, config.key_hash) {
      Ok(entries) => Either::Left(entries),
      Err(error) => Either::Right(std::iter::once(Err(error))),
    }
  }

  fn scan_shard<F: Fn(u64) -> bool + Copy>(
    &self,
    shard: u32,
    matches: F,
  ) -> impl Iterator<Item = Result<CacheKey>> + use<F> {
    // meta_info is newest first. Reverse entries within each meta to match lookup order.
    let streams = self
      .metas
      .iter()
      .flat_map(|meta| meta.entries.iter().rev())
      .filter(|file| self.bits.shard_of(file.min_hash) == shard)
      .map(|file| {
        self
          .open_sst(file)
          .filter_ok(move |entry| matches(entry.key_hash()))
      });

    // Deduplicate before dropping tombstones so deleted keys stay hidden.
    let entries = match streams.exactly_one() {
      Ok(single) => Either::Left(single),
      Err(streams) => Either::Right(
        streams
          .enumerate()
          .map(|(order, entries)| entries.map(move |entry| (order, entry)))
          .kmerge_by(|(i, a), (j, b)| (sst_key(a), i) < (sst_key(b), j))
          .map(|(_, entry)| entry)
          .dedup_by(|a, b| a.is_ok() && sst_key(a) == sst_key(b)),
      ),
    };
    entries
      .filter_ok(|entry| !matches!(entry.value(), EntryValue::KeyDeleted))
      .map(|result| {
        let entry = result?;
        std::str::from_utf8(entry.key_bytes())
          .map(CacheKey::new)
          .map_err(|e| rspack_error::error!("Invalid cache key in SST: {e}"))
      })
  }
}

// Match the SST sort order. Errors sort first so the scan can fail immediately.
fn sst_key(entry: &SstEntryResult) -> Option<(u64, &[u8])> {
  let entry = entry.as_ref().ok()?;
  Some((entry.key_hash(), entry.key_bytes()))
}

fn compact_config(mode: CompactionMode) -> CompactConfig {
  let parallelism = RayonParallelScheduler.parallelism();
  CompactConfig {
    max_space_amplification_percent: 50,
    min_bottom_merge_bytes: 1024 * 1024,
    max_files_above_bottom: 6,
    rewrite_per_fresh_byte: 3.0,
    size_ratio_percent: 100,
    max_merge_jobs: match mode {
      CompactionMode::Idle => parallelism / 2,
      CompactionMode::Shutdown => parallelism,
    }
    .max(4),
  }
}

fn database_config() -> DbConfig<{ DatabaseFamily::COUNT }> {
  let mut config = DbConfig::new();
  for family in DatabaseFamily::ALL {
    let family_config = &mut config.family_configs[family.index()];
    family_config.name = family.name();
    family_config.initial_shard_bits = ShardBits::new(family.initial_shard_bits());
  }
  config
}
