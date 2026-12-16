use std::{
  fmt,
  hash::Hasher,
  time::{SystemTime, UNIX_EPOCH},
};

use rayon::iter::{IndexedParallelIterator, IntoParallelIterator, ParallelIterator};
use rspack_error::{Error, Result, error_bail};
use rspack_paths::{Utf8Component, Utf8Path, Utf8PathBuf};
use turbo_persistence::{
  CompactConfig, DbConfig, KeyBase, ParallelScheduler, QueryKey, SerialScheduler, StoreKey,
  TurboPersistence,
};

use crate::cache::{
  CacheKey,
  db::{DatabaseFamily, DatabaseValue, DatabaseWrite},
  file_cache_strategy::WriteBatch,
};

const STALE_DIRECTORY: &str = "_stale";

const COMPACT_CONFIG: CompactConfig = CompactConfig {
  max_space_amplification_percent: 50,
  min_bottom_merge_bytes: 1024 * 1024,
  max_files_above_bottom: 6,
  rewrite_per_fresh_byte: 3.0,
  size_ratio_percent: 100,
  max_merge_jobs: 16,
};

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

  fn spawn_blocking(&self, f: impl FnOnce() + Send + 'static) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
      drop(handle.spawn_blocking(f));
    } else {
      rayon::spawn(f);
    }
  }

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
  pub fn new(base_path: Utf8PathBuf, path: Utf8PathBuf, readonly: bool) -> Self {
    Self {
      inner: None,
      base_path,
      path,
      readonly,
    }
  }

  pub fn open(&mut self) -> Result<()> {
    let inner = open_database(&self.path, self.readonly)
      .map_err(|error| error.wrap_err(format!("Open cache database from {} failed", self.path)))?;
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

  pub fn write_batch(&self, entries: WriteBatch<'_>) -> Result<usize> {
    let Some(inner) = &self.inner else {
      return Ok(0);
    };
    let batch = inner.write_batch::<CacheKey>()?;
    let put = |count, (family, key, value): DatabaseWrite| -> Result<usize> {
      batch.put(family.index() as u32, key, value.into())?;
      Ok(count + 1)
    };
    let writes_len = if RayonParallelScheduler.parallelism() <= 1 {
      entries.into_iter().try_fold(0, put)?
    } else {
      entries
        .into_par_iter()
        .try_fold(|| 0, put)
        .try_reduce(|| 0, |a, b| Ok(a + b))?
    };
    if writes_len > 0 {
      inner.commit_write_batch(batch)?;
    }
    Ok(writes_len)
  }

  pub fn compact(&self) -> Result<bool> {
    let Some(inner) = &self.inner else {
      return Ok(false);
    };
    if self.readonly || inner.is_empty() {
      return Ok(false);
    }
    Ok(inner.compact(&COMPACT_CONFIG)?.is_some())
  }

  pub fn has_unrecoverable_write_error(&self) -> bool {
    self
      .inner
      .as_ref()
      .is_some_and(Inner::has_unrecoverable_write_error)
  }

  pub fn reset(&mut self) -> Result<()> {
    let had_open_database = self.inner.is_some();
    if let Some(old_database) = self.inner.take() {
      old_database.clear_cache();
      old_database.shutdown();
    }

    if self.readonly {
      if !had_open_database {
        error_bail!("cannot reset cache database in readonly mode");
      }
      return Ok(());
    }

    if !had_open_database {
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

  pub fn shutdown(self) -> Result<()> {
    if let Some(inner) = self.inner {
      inner.clear_cache();
      inner.shutdown();
    }
    Ok(())
  }
}

fn is_strict_subpath(base_path: &Utf8Path, path: &Utf8Path) -> bool {
  let Ok(relative) = path.strip_prefix(base_path) else {
    return false;
  };
  let mut components = relative.components();
  matches!(components.next(), Some(Utf8Component::Normal(first)) if first != STALE_DIRECTORY)
    && components.all(|component| matches!(component, Utf8Component::Normal(_)))
}

fn move_to_stale(base_path: &Utf8Path, path: &Utf8Path) -> Result<()> {
  if !path.is_dir() {
    return Ok(());
  }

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

fn open_database(path: &Utf8Path, readonly: bool) -> Result<Inner> {
  let config = database_config();
  let db = if readonly {
    Inner::open_read_only_with_config(path.as_std_path().to_path_buf(), config)
  } else {
    Inner::open_with_config(path.as_std_path().to_path_buf(), config)
  }?;
  Ok(db)
}

fn database_config() -> DbConfig<{ DatabaseFamily::COUNT }> {
  let mut config = DbConfig::new();
  for family in DatabaseFamily::ALL {
    config.family_configs[family.index()].name = family.name();
  }
  config
}
