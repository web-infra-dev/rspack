use std::{
  fs::TryLockError,
  mem::{replace, take},
  sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use rayon::iter::{IntoParallelIterator, ParallelIterator};
use rspack_error::Result;
use rspack_paths::{InternedPathSet, Utf8Path, Utf8PathBuf};
use rspack_util::fx_hash::{FxDashMap, FxDashSet};
use tokio::sync::Notify;

use super::{
  CacheKey, CacheValue, Etag,
  access_history::{AccessHistory, AccessHistoryUpdate},
  cache_value::{
    CacheEntry, CacheValueData, CacheValueDecoder, CacheValueEncoder, ErasedCacheValue,
  },
  db::{CompactionMode, Database, DatabaseFamily, DatabaseWrite, hash_key},
  snapshot::FileSystemInfo,
  validator::{CacheValidator, CacheValidatorResult},
};
use crate::{InfrastructureLogger, Logger, cache::CacheCodec};

const VALIDATOR_KEY: &str = "validator";
const MAX_IDLE_COMPACTION_PASSES: usize = 10;

#[derive(Debug)]
struct PendingEntry {
  entry: CacheEntry,
  encoder: CacheValueEncoder,
}

#[derive(Debug)]
struct State {
  database: Database,
  pending_entries: FxDashMap<CacheKey, PendingEntry>,
  new_build_dependencies: Mutex<Option<InternedPathSet>>,
  accessed_key_hashes: Option<FxDashSet<u64>>,
}

impl State {
  fn record_access(&self, key: &CacheKey) {
    if let Some(hashes) = &self.accessed_key_hashes {
      hashes.insert(hash_key(key));
    }
  }

  fn new_build_dependencies(&self) -> MutexGuard<'_, Option<InternedPathSet>> {
    self.new_build_dependencies.lock().expect("should lock")
  }

  fn has_pending_changes(&self) -> bool {
    !self.pending_entries.is_empty()
      || self
        .accessed_key_hashes
        .as_ref()
        .is_some_and(|hashes| !hashes.is_empty())
      || self.new_build_dependencies().is_some()
  }
}

struct FlushSnapshot {
  entries: FxDashMap<CacheKey, PendingEntry>,
  new_build_dependencies: Option<InternedPathSet>,
  accessed_key_hashes: Option<FxDashSet<u64>>,
}

pub struct WriteBatch<'a> {
  entries: FxDashMap<CacheKey, PendingEntry>,
  validator: Option<DatabaseWrite>,
  access_history: AccessHistoryUpdate<'a>,
  handle: &'a FileCacheHandle,
}

impl WriteBatch<'_> {
  pub fn into_iter(self) -> impl Iterator<Item = Result<DatabaseWrite>> {
    self
      .entries
      .into_iter()
      .filter_map(|entry| self.handle.encode(entry))
      .chain(self.validator)
      .map(Ok)
      .chain(self.access_history.into_iter())
  }

  pub fn into_par_iter(self) -> impl ParallelIterator<Item = Result<DatabaseWrite>> {
    self
      .entries
      .into_par_iter()
      .filter_map(|entry| self.handle.encode(entry))
      .chain(self.validator)
      .map(Ok)
      .chain(self.access_history.into_par_iter())
  }
}

/// The idle worker owns the strategy and updates its metadata serially.
#[derive(Debug)]
pub struct FileCacheStrategy {
  validator: CacheValidator,
  access_history: AccessHistory,
  handle: Arc<FileCacheHandle>,
}

#[derive(Debug)]
enum Session {
  // Readers wait on the current attempt only, never on the process holding the lock.
  Opening(Arc<OnceLock<()>>),
  // Only writable loader caches can retry at the next build boundary.
  Contended,
  Ready(Box<State>),
  Unavailable,
}

/// Shared by the compiler and the idle worker.
#[derive(Debug)]
pub struct FileCacheHandle {
  codec: CacheCodec,
  file_system_info: Option<FileSystemInfo>,
  readonly: bool,
  max_age: Option<u64>,
  logger: Arc<InfrastructureLogger>,
  session: RwLock<Session>,
  unavailable: Notify,
}

impl FileCacheStrategy {
  pub fn new(
    readonly: bool,
    max_age: Option<u64>,
    cache_version: String,
    build_dependencies: InternedPathSet,
    codec: CacheCodec,
    file_system_info: Option<FileSystemInfo>,
    logger: Arc<InfrastructureLogger>,
  ) -> Self {
    Self {
      validator: CacheValidator::new(cache_version, build_dependencies),
      access_history: AccessHistory::Disabled {
        clear_pending: false,
      },
      handle: Arc::new(FileCacheHandle {
        codec,
        file_system_info,
        readonly,
        max_age,
        logger,
        session: RwLock::new(Session::Opening(Default::default())),
        unavailable: Notify::new(),
      }),
    }
  }

  pub fn handle(&self) -> Arc<FileCacheHandle> {
    Arc::clone(&self.handle)
  }

  pub async fn db_init(&mut self, (base_path, path): (Utf8PathBuf, Utf8PathBuf)) {
    let handle = &self.handle;
    let logger = handle.logger();
    let start = logger.time("open cache database");
    // Lock contention must never trigger recovery of another session's database.
    let Some(mut database) = handle.lock_database(base_path, &path) else {
      return;
    };
    if let Err(open_error) = database.open() {
      if handle.is_readonly() {
        handle.session_unavailable(Some(&open_error));
        return;
      }
      if let Err(reset_error) = database.reset() {
        let error = open_error.wrap_err(format!("Failed to reset cache database: {reset_error}"));
        handle.session_unavailable(Some(&error));
        return;
      }
      logger.warn(format!(
        "Resetting persistent cache because the existing cache database could not be opened: {open_error:#}"
      ));
    }
    logger.time_end(start);

    if !database.is_empty() {
      let start = logger.time("validate cache database");
      if let Err(e) = self.db_validate(&mut database).await {
        database.shutdown();
        self.handle.session_unavailable(Some(&e));
        return;
      }
      self.handle.logger().time_end(start);
    }

    self.access_history.restore(&database, &self.handle);
    self.handle.replace_session(Session::Ready(Box::new(State {
      database,
      pending_entries: Default::default(),
      new_build_dependencies: Default::default(),
      accessed_key_hashes: matches!(self.access_history, AccessHistory::Enabled(_))
        .then(FxDashSet::default),
    })));
  }

  async fn db_validate(&mut self, database: &mut Database) -> Result<()> {
    let validation = {
      let data = database.get(DatabaseFamily::Metadata, &CacheKey::new(VALIDATOR_KEY))?;
      self
        .validator
        .validate(data.as_deref(), &self.handle)
        .await?
    };
    let logger = self.handle.logger();
    match validation {
      CacheValidatorResult::Valid => return Ok(()),
      CacheValidatorResult::InvalidVersion => {
        logger.log("Resetting cache, the cache version doesn't match");
      }
      CacheValidatorResult::InvalidBuildDependencies => {
        logger.log("Resetting cache, build dependencies have changed");
      }
      CacheValidatorResult::InvalidError => {
        logger.warn("Resetting cache, unexpected error occurred");
      }
    }
    database.reset()
  }

  pub async fn after_all_stored(
    &mut self,
    mode: CompactionMode,
    check_idle_ended: impl FnMut() -> bool,
  ) {
    if let Err(e) = self.after_all_stored_impl(mode, check_idle_ended).await {
      self.handle.session_unavailable(Some(&e));
    }
  }

  async fn after_all_stored_impl(
    &mut self,
    mode: CompactionMode,
    mut check_idle_ended: impl FnMut() -> bool,
  ) -> Result<()> {
    let handle = &self.handle;
    if handle.is_readonly() {
      return Ok(());
    }

    let logger = handle.logger();
    if let Some(FlushSnapshot {
      entries,
      new_build_dependencies,
      accessed_key_hashes,
    }) = self.take_snapshot()
    {
      logger.log("Storing cache...");
      let start = logger.time("store cache");

      // A hit-only flush can update history without changing the validator.
      let validator = if entries.is_empty() && new_build_dependencies.is_none() {
        None
      } else {
        self
          .validator
          .update(new_build_dependencies, handle)
          .await?
          .map(|value| DatabaseWrite::Put(DatabaseFamily::Metadata, VALIDATOR_KEY.into(), value))
      };

      let writes_len = {
        let session = handle.read_session();
        let Session::Ready(state) = &*session else {
          return Ok(());
        };
        let access_history =
          self
            .access_history
            .update(accessed_key_hashes, &state.database, handle.codec())?;
        state.database.write_batch(WriteBatch {
          entries,
          validator,
          access_history,
          handle,
        })?
      };
      logger.time_end(start);

      logger.log(format!("Stored cache ({writes_len} items)"));
    }

    let session = handle.read_session();
    let Session::Ready(state) = &*session else {
      return Ok(());
    };
    let max_compaction_passes = match mode {
      CompactionMode::Idle => MAX_IDLE_COMPACTION_PASSES,
      CompactionMode::Shutdown => 1,
    };
    for _ in 0..max_compaction_passes {
      if check_idle_ended() {
        return Ok(());
      }
      match state.database.compact(mode) {
        Ok(true) => {}
        Ok(false) => break,
        Err(error) => {
          logger.warn(format!("Failed to compact cache database: {error:#}"));
          if state.database.has_unrecoverable_write_error() {
            return Err(error);
          }
          break;
        }
      }
    }
    if check_idle_ended() {
      return Ok(());
    }
    if let Err(error) = state.database.cleanup_stale() {
      logger.warn(format!(
        "Failed to clean up stale cache databases: {error:#}"
      ));
    }
    Ok(())
  }

  pub async fn shutdown(&mut self) {
    self
      .after_all_stored(CompactionMode::Shutdown, || false)
      .await;
    self.handle.session_unavailable(None);
  }

  pub fn has_pending_changes(&self) -> bool {
    matches!(&*self.handle.read_session(), Session::Ready(state) if state.has_pending_changes())
  }

  fn take_snapshot(&self) -> Option<FlushSnapshot> {
    let mut session = self.handle.write_session();
    let Session::Ready(state) = &mut *session else {
      return None;
    };
    let update_history = self.handle.max_age().is_some()
      && self.access_history.needs_update()
      && !state.database.is_empty();
    if !state.has_pending_changes() && !update_history {
      return None;
    }

    Some(FlushSnapshot {
      entries: take(&mut state.pending_entries),
      new_build_dependencies: state
        .new_build_dependencies
        .get_mut()
        .expect("should lock")
        .take(),
      accessed_key_hashes: state.accessed_key_hashes.as_mut().map(take),
    })
  }

  pub fn is_available(&self) -> bool {
    self.handle.is_available()
  }

  pub async fn wait_until_unavailable(&self) {
    self.handle.unavailable.notified().await;
  }

  pub fn store_build_dependencies(&self, dependencies: InternedPathSet) {
    self.handle.store_build_dependencies(dependencies);
  }
}

impl FileCacheHandle {
  pub fn codec(&self) -> &CacheCodec {
    &self.codec
  }

  pub fn file_system_info(&self) -> Option<&FileSystemInfo> {
    self.file_system_info.as_ref()
  }

  pub fn is_readonly(&self) -> bool {
    self.readonly
  }

  pub fn max_age(&self) -> Option<u64> {
    self.max_age
  }

  pub fn logger(&self) -> &InfrastructureLogger {
    &self.logger
  }

  fn is_loader_cache(&self) -> bool {
    // Only the compiler database tracks build dependencies.
    self.file_system_info.is_none()
  }

  fn lock_database(&self, base_path: Utf8PathBuf, path: &Utf8Path) -> Option<Database> {
    match Database::new(base_path, path, self.readonly) {
      Ok(database) => return Some(database),
      Err(TryLockError::WouldBlock) if self.is_loader_cache() => {
        // Independent named caches share this database. Avoid a second warning.
        self
          .logger
          .log(format!("cache database is already in use: {path}"));
        if self.readonly {
          self.session_unavailable(None);
        } else {
          self.replace_session(Session::Contended);
        }
      }
      Err(TryLockError::WouldBlock) => {
        self.session_unavailable(Some(&rspack_error::error!(
          "cache database is already in use: {path}"
        )));
      }
      // A pre-warmed compiler cache may not include a shared loader cache.
      Err(TryLockError::Error(error))
        if self.readonly
          && self.is_loader_cache()
          && error.kind() == std::io::ErrorKind::NotFound =>
      {
        self.session_unavailable(None);
      }
      Err(TryLockError::Error(error)) => {
        let error = rspack_error::Error::from(error)
          .wrap_err(format!("Failed to lock cache database {path}"));
        self.session_unavailable(Some(&error));
      }
    }
    None
  }

  fn read_session(&self) -> RwLockReadGuard<'_, Session> {
    self
      .session
      .read()
      .expect("cache state lock should not be poisoned")
  }

  fn write_session(&self) -> RwLockWriteGuard<'_, Session> {
    self
      .session
      .write()
      .expect("cache state lock should not be poisoned")
  }

  // Only cache consumers wait. The idle worker may still be processing commands
  // queued before the build that requested a retry.
  fn wait_for_session(&self) -> RwLockReadGuard<'_, Session> {
    loop {
      let session = self.read_session();
      let Session::Opening(ready) = &*session else {
        return session;
      };
      let ready = Arc::clone(ready);
      drop(session);
      ready.wait();
    }
  }

  fn replace_session(&self, next: Session) -> Session {
    let previous = replace(&mut *self.write_session(), next);
    if let Session::Opening(ready) = &previous {
      let _ = ready.set(());
    }
    previous
  }

  pub(super) fn prepare_retry(&self) -> bool {
    // A healthy database can be compacting under a read lock. Don't wait for
    // exclusive access on every build just to check whether we need a retry.
    if !matches!(*self.read_session(), Session::Contended) {
      return false;
    }
    let mut session = self.write_session();
    if !matches!(*session, Session::Contended) {
      return false;
    }
    *session = Session::Opening(Default::default());
    true
  }

  pub fn is_available(&self) -> bool {
    !matches!(*self.read_session(), Session::Unavailable)
  }

  pub(super) fn session_unavailable(&self, error: Option<&rspack_error::Error>) {
    let previous = self.replace_session(Session::Unavailable);
    if matches!(previous, Session::Unavailable) {
      return;
    }

    if let Some(error) = error {
      self.logger.warn(format!(
        "Filesystem cache unavailable for this session: {error:#}"
      ));
    }

    if let Session::Ready(mut state) = previous {
      drop(state.pending_entries);
      state.database.shutdown();
    }
    // Notify to exit background job
    self.unavailable.notify_one();
  }

  pub fn touch(&self, key: &CacheKey) {
    // Untracked memory hits must not wait for the database to open.
    if self.max_age.is_some_and(|age| age != 0)
      && let Session::Ready(state) = &*self.wait_for_session()
    {
      state.record_access(key);
    }
  }

  pub fn store<T: CacheValueData>(&self, key: CacheKey, etag: Option<Etag>, value: CacheValue<T>) {
    self.store_erased(key, etag, value.erase(), CacheValue::<T>::encoder());
  }

  fn store_erased(
    &self,
    key: CacheKey,
    etag: Option<Etag>,
    value: ErasedCacheValue,
    encoder: CacheValueEncoder,
  ) {
    if self.readonly {
      return;
    }
    let session = self.wait_for_session();
    let Session::Ready(state) = &*session else {
      return;
    };
    // Keep the write and its access in the same snapshot so GC can't delete this key.
    state.record_access(&key);
    state.pending_entries.insert(
      key,
      PendingEntry {
        entry: CacheEntry::new(etag, value),
        encoder,
      },
    );
  }

  pub fn store_build_dependencies(&self, dependencies: InternedPathSet) {
    if self.readonly || self.is_loader_cache() {
      return;
    }
    let session = self.wait_for_session();
    let Session::Ready(state) = &*session else {
      return;
    };
    state
      .new_build_dependencies()
      .get_or_insert_default()
      .extend(dependencies);
  }

  pub fn restore<T: CacheValueData>(
    &self,
    key: &CacheKey,
    etag: Option<&Etag>,
  ) -> Option<CacheValue<T>> {
    self
      .restore_erased(key, etag, CacheValue::<T>::decoder())
      .and_then(ErasedCacheValue::downcast)
  }

  fn restore_erased(
    &self,
    key: &CacheKey,
    etag: Option<&Etag>,
    decoder: CacheValueDecoder,
  ) -> Option<ErasedCacheValue> {
    let session = self.wait_for_session();
    let Session::Ready(state) = &*session else {
      return None;
    };
    if let Some(pending) = state.pending_entries.get(key) {
      return pending
        .entry
        .matches(etag)
        .then(|| pending.entry.value().clone());
    }

    let result = state.database.get(DatabaseFamily::Cache, key);
    let entry = match result {
      Ok(entry) => entry,
      Err(e) => {
        drop(session);
        self.session_unavailable(Some(&e));
        return None;
      }
    };
    let entry = entry?;
    match decoder(&entry, etag, &self.codec) {
      Ok(decoded) => decoded.inspect(|_| state.record_access(key)),
      Err(e) => {
        self
          .logger
          .warn(format!("Failed to decode cache entry for key {key}: {e:#}"));
        None
      }
    }
  }

  fn encode(&self, (key, pending): (CacheKey, PendingEntry)) -> Option<DatabaseWrite> {
    match (pending.encoder)(&pending.entry, &self.codec) {
      Ok(value) => Some(DatabaseWrite::Put(DatabaseFamily::Cache, key, value)),
      Err(error) => {
        self.logger.warn(format!(
          "Failed to encode cache entry for key {key}: {error:#}"
        ));
        None
      }
    }
  }
}
