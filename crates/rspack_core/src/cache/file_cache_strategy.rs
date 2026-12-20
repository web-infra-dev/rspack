use std::{
  fmt,
  sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use rayon::iter::{IntoParallelIterator, ParallelIterator};
use rspack_error::Result;
use rspack_paths::{InternedPathSet, Utf8PathBuf};
use rspack_util::fx_hash::FxDashMap;
use tokio::sync::Notify;

use super::{
  CacheKey, CacheValue, Etag,
  access_history::{AccessHistory, AccessLog, MaxAgeWrites},
  cache_value::{
    CacheEntry, CacheValueData, CacheValueDecoder, CacheValueEncoder, ErasedCacheValue,
  },
  db::{CompactionMode, Database, DatabaseFamily, DatabaseWrite},
  snapshot::FileSystemInfo,
  validator::{CacheValidator, CacheValidatorResult},
};
use crate::{InfrastructureLogger, Logger, cache::CacheCodec};

const VALIDATOR_KEY: &str = "validator";
const MAX_IDLE_COMPACTION_PASSES: usize = 10;

#[derive(Debug, Default)]
struct PendingWrites {
  entries: FxDashMap<CacheKey, PendingWrite>,
  new_build_dependencies: Mutex<Option<InternedPathSet>>,
}

#[derive(Debug)]
struct PendingWrite {
  entry: CacheEntry,
  encoder: CacheValueEncoder,
}

impl PendingWrites {
  fn new_build_dependencies(&self) -> MutexGuard<'_, Option<InternedPathSet>> {
    self.new_build_dependencies.lock().expect("should lock")
  }

  fn is_empty(&self) -> bool {
    self.entries.is_empty() && self.new_build_dependencies().is_none()
  }
}

pub struct WriteBatch<'a> {
  entries: FxDashMap<CacheKey, PendingWrite>,
  validator: Option<DatabaseWrite>,
  max_age: MaxAgeWrites<'a>,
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
      .chain(self.max_age.into_iter())
  }

  pub fn into_par_iter(self) -> impl ParallelIterator<Item = Result<DatabaseWrite>> {
    self
      .entries
      .into_par_iter()
      .filter_map(|entry| self.handle.encode(entry))
      .chain(self.validator)
      .map(Ok)
      .chain(self.max_age.into_par_iter())
  }
}

struct State {
  database: Database,
  accesses: AccessLog,
  pending_writes: PendingWrites,
}

impl std::fmt::Debug for State {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("State")
      .field("database", &"..")
      .field("pending_writes", &self.pending_writes)
      .finish()
  }
}

/// The idle worker owns the strategy and updates its metadata serially.
#[derive(Debug)]
pub struct FileCacheStrategy {
  validator: CacheValidator,
  access_history: AccessHistory,
  handle: Arc<FileCacheHandle>,
}

/// Shared by the compiler and the idle worker.
#[derive(Debug)]
pub struct FileCacheHandle {
  codec: CacheCodec,
  file_system_info: Option<FileSystemInfo>,
  readonly: bool,
  max_age: Option<u64>,
  logger: Arc<InfrastructureLogger>,
  // Unset: initializing; Some: available; None: unavailable.
  state: OnceLock<RwLock<Option<State>>>,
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
      validator: CacheValidator::new(
        rspack_workspace::rspack_pkg_version!().to_string(),
        cache_version,
        build_dependencies,
      ),
      access_history: AccessHistory::Disable { clear: false },
      handle: Arc::new(FileCacheHandle {
        codec,
        file_system_info,
        readonly,
        max_age,
        logger,
        state: OnceLock::new(),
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
    let mut database = Database::new(base_path, path, handle.is_readonly());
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

    let accesses = self.access_history.restore(&database, &self.handle);
    self
      .handle
      .state
      .set(RwLock::new(Some(State {
        database,
        accesses,
        pending_writes: Default::default(),
      })))
      .expect("cache state should be initialized only once");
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
      CacheValidatorResult::Valid => {}
      CacheValidatorResult::InvalidVersion => {
        logger.log("Resetting cache, the cache version doesn't match");
        database.reset()?;
      }
      CacheValidatorResult::InvalidBuildDependencies => {
        logger.log("Resetting cache, build dependencies have changed");
        database.reset()?;
      }
      CacheValidatorResult::InvalidError => {
        logger.warn("Resetting cache, unexpected error occurred");
        database.reset()?;
      }
    }
    Ok(())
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
    if self.has_pending_writes() {
      logger.log("Storing cache...");
      let start = logger.time("store cache");

      // Take one snapshot. Concurrent hits and stores go to the next flush.
      let (entries, new_build_dependencies, accesses) = {
        let mut state = handle.write_state();
        let Some(state) = state.as_mut() else {
          return Ok(());
        };
        (
          std::mem::take(&mut state.pending_writes.entries),
          state.pending_writes.new_build_dependencies().take(),
          state.accesses.take(),
        )
      };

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
        let state = handle.read_state();
        let Some(state) = state.as_ref() else {
          return Ok(());
        };
        let max_age =
          self
            .access_history
            .update(accesses, &entries, &state.database, handle.codec())?;
        state.database.write_batch(WriteBatch {
          entries,
          validator,
          max_age,
          handle,
        })?
      };
      logger.time_end(start);

      logger.log(format!("Stored cache ({writes_len} items)"));
    }

    let state = handle.read_state();
    let Some(state) = state.as_ref() else {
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

  pub fn has_pending_writes(&self) -> bool {
    self.handle.read_state().as_ref().is_some_and(|state| {
      !state.pending_writes.is_empty()
        // A shared loader cache opened by a reader waits for an actual write.
        || (self.handle.max_age().is_some()
          && self.access_history.needs_flush(&state.accesses, &state.database))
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

  fn read_state(&self) -> RwLockReadGuard<'_, Option<State>> {
    self
      .state
      .wait()
      .read()
      .expect("cache state lock should not be poisoned")
  }

  fn write_state(&self) -> RwLockWriteGuard<'_, Option<State>> {
    self
      .state
      .wait()
      .write()
      .expect("cache state lock should not be poisoned")
  }

  pub fn is_available(&self) -> bool {
    // Uninitialized or initialized and not unavailable.
    self.state.get().is_none() || self.read_state().is_some()
  }

  fn session_unavailable(&self, error: Option<&rspack_error::Error>) {
    let state = if self.state.get().is_some() {
      let Some(state) = self.write_state().take() else {
        return;
      };
      Some(state)
    } else {
      None
    };

    if let Some(error) = error {
      self.logger.warn(format!(
        "Filesystem cache unavailable for this session: {error:#}"
      ));
    }

    if let Some(State {
      mut database,
      pending_writes,
      ..
    }) = state
    {
      drop(pending_writes);
      database.shutdown();
    } else {
      self
        .state
        .set(RwLock::new(None))
        .expect("cache state should be initialized only once");
    }
    // Notify to exit background job
    self.unavailable.notify_one();
  }

  pub fn touch(&self, key: &CacheKey) {
    if self.max_age.is_some_and(|age| age != 0)
      && let Some(state) = self.read_state().as_ref()
    {
      state.accesses.record(key);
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
    let state = self.read_state();
    let Some(state) = state.as_ref() else {
      return;
    };
    state.pending_writes.entries.insert(
      key,
      PendingWrite {
        entry: CacheEntry::new(etag, value),
        encoder,
      },
    );
  }

  pub fn store_build_dependencies(&self, dependencies: InternedPathSet) {
    if self.readonly || self.file_system_info.is_none() {
      return;
    }
    let state = self.read_state();
    let Some(state) = state.as_ref() else {
      return;
    };
    state
      .pending_writes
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
    let state_guard = self.read_state();
    let state = state_guard.as_ref()?;
    if let Some(pending) = state.pending_writes.entries.get(key) {
      return pending
        .entry
        .matches(etag)
        .then(|| pending.entry.value().clone());
    }

    let result = state.database.get(DatabaseFamily::Cache, key);
    let entry = match result {
      Ok(entry) => entry,
      Err(e) => {
        drop(state_guard);
        self.session_unavailable(Some(&e));
        return None;
      }
    };
    let entry = entry?;
    match decoder(&entry, etag, &self.codec) {
      Ok(decoded) => decoded.inspect(|_| state.accesses.record(key)),
      Err(e) => {
        self
          .logger
          .warn(format!("Failed to decode cache entry for key {key}: {e:#}"));
        None
      }
    }
  }

  fn encode(&self, (key, pending): (CacheKey, PendingWrite)) -> Option<DatabaseWrite> {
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
