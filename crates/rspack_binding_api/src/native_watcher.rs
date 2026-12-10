use std::{
  boxed::Box,
  sync::{Arc, Mutex, RwLock},
  time::{Duration, SystemTime, UNIX_EPOCH},
};

use napi::{Either, bindgen_prelude::*};
use napi_derive::*;
use rspack_napi::threadsafe_function::ThreadsafeFunction;
use rspack_paths::{InternedPath, Utf8Path, Utf8PathBuf};
use rspack_regex::RspackRegex;
use rspack_watcher::{
  DiskInputFileSystem, FsEventKind, FsWatcher, FsWatcherIgnored, FsWatcherIgnoredItem,
  FsWatcherOptions, IgnoredFn, TimeInfoEntries, TimeInfoEntry, WatchFileMetadata,
  WatchInputFileSystem,
};
use rustc_hash::FxHashSet;

use crate::virtual_modules::{JsVirtualFileStore, VirtualFileStore};

/// A [`WatchInputFileSystem`] compositing the physical disk and a
/// [`VirtualFileStore`]: virtual files shadow disk files, real directories take
/// precedence over implicit virtual ancestor directories (falling back to
/// virtual directories when absent from disk), and `read_dir` merges and
/// deduplicates entries from both layers.
struct VirtualAwareInputFileSystem {
  store: Arc<RwLock<dyn VirtualFileStore>>,
}

impl std::fmt::Debug for VirtualAwareInputFileSystem {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("VirtualAwareInputFileSystem").finish()
  }
}

fn to_watch_file_metadata(meta: rspack_fs::FileMetadata) -> WatchFileMetadata {
  WatchFileMetadata {
    is_file: meta.is_file,
    is_dir: meta.is_directory,
    is_symlink: meta.is_symlink,
    modified: Some(timestamp_to_system_time(meta.mtime_ms)),
    created: Some(timestamp_to_system_time(meta.ctime_ms)),
  }
}

impl VirtualAwareInputFileSystem {
  fn virtual_metadata(&self, path: &Utf8Path) -> Option<WatchFileMetadata> {
    self
      .store
      .read()
      .ok()
      .and_then(|store| store.get_file_metadata(path))
      .map(to_watch_file_metadata)
  }
}

impl WatchInputFileSystem for VirtualAwareInputFileSystem {
  fn metadata(&self, path: &Utf8Path) -> std::io::Result<WatchFileMetadata> {
    let virtual_meta = self.virtual_metadata(path);
    if let Some(meta) = virtual_meta
      && meta.is_file
    {
      return Ok(meta);
    }
    match DiskInputFileSystem.metadata(path) {
      Ok(disk_meta) => Ok(disk_meta),
      Err(err) => match virtual_meta {
        Some(meta) if err.kind() == std::io::ErrorKind::NotFound => Ok(meta),
        _ => Err(err),
      },
    }
  }

  fn symlink_metadata(&self, path: &Utf8Path) -> std::io::Result<WatchFileMetadata> {
    let virtual_meta = self.virtual_metadata(path);
    if let Some(meta) = virtual_meta
      && meta.is_file
    {
      return Ok(meta);
    }
    match DiskInputFileSystem.symlink_metadata(path) {
      Ok(disk_meta) => Ok(disk_meta),
      Err(err) => match virtual_meta {
        Some(meta) if err.kind() == std::io::ErrorKind::NotFound => Ok(meta),
        _ => Err(err),
      },
    }
  }

  fn read_dir(&self, path: &Utf8Path) -> std::io::Result<Vec<String>> {
    let virtual_entries = self
      .store
      .read()
      .ok()
      .and_then(|store| store.read_dir(path));
    match (DiskInputFileSystem.read_dir(path), virtual_entries) {
      (Ok(mut disk_entries), Some(virtual_entries)) => {
        let mut seen: FxHashSet<String> = disk_entries.iter().cloned().collect();
        for entry in virtual_entries {
          if seen.insert(entry.clone()) {
            disk_entries.push(entry);
          }
        }
        Ok(disk_entries)
      }
      (Ok(disk_entries), None) => Ok(disk_entries),
      (Err(err), Some(virtual_entries)) if err.kind() == std::io::ErrorKind::NotFound => {
        Ok(virtual_entries)
      }
      (Err(err), _) => Err(err),
    }
  }

  fn read_link(&self, path: &Utf8Path) -> std::io::Result<Utf8PathBuf> {
    if self.virtual_metadata(path).is_some_and(|meta| meta.is_file) {
      return Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "virtual file is not a symbolic link",
      ));
    }
    DiskInputFileSystem.read_link(path)
  }

  fn canonicalize(&self, path: &Utf8Path) -> std::io::Result<Utf8PathBuf> {
    let virtual_meta = self.virtual_metadata(path);
    if virtual_meta.is_some_and(|meta| meta.is_file) {
      return Ok(path.to_path_buf());
    }
    match DiskInputFileSystem.canonicalize(path) {
      Ok(real) => Ok(real),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound && virtual_meta.is_some() => {
        Ok(path.to_path_buf())
      }
      Err(err) => Err(err),
    }
  }
}

type JsWatcherIgnoredItem = Either<String, RspackRegex>;
type JsWatcherIgnored = Either5<
  String,
  Vec<String>,
  RspackRegex,
  ThreadsafeFunction<String, bool>,
  Vec<JsWatcherIgnoredItem>,
>;

fn to_fs_watcher_ignored(ignored: Option<JsWatcherIgnored>) -> FsWatcherIgnored {
  if let Some(ignored) = ignored {
    match ignored {
      Either5::A(path) => FsWatcherIgnored::Path(path),
      Either5::B(paths) => FsWatcherIgnored::Paths(paths),
      Either5::C(regex) => FsWatcherIgnored::Regex(regex),
      Either5::D(func) => FsWatcherIgnored::Function(to_ignored_fn(func)),
      Either5::E(items) => FsWatcherIgnored::Mixed(
        items
          .into_iter()
          .map(|item| match item {
            Either::A(path) => FsWatcherIgnoredItem::Path(path),
            Either::B(regex) => FsWatcherIgnoredItem::Regex(regex),
          })
          .collect(),
      ),
    }
  } else {
    FsWatcherIgnored::None
  }
}

fn to_ignored_fn(func: ThreadsafeFunction<String, bool>) -> IgnoredFn {
  Arc::new(move |path: String| {
    let func = func.clone();
    Box::pin(async move {
      match func.call_with_sync(path.clone()).await {
        Ok(ignored) => ignored,
        Err(e) => {
          tracing::error!("failed to call the `ignored` function with `{path}`: {e}");
          false
        }
      }
    })
  })
}

#[napi(object, object_to_js = false)]
pub struct NativeWatcherOptions {
  pub follow_symlinks: Option<bool>,

  pub poll_interval: Option<u32>,

  pub aggregate_timeout: Option<u32>,

  #[napi(ts_type = "string | RegExp | (string | RegExp)[] | ((entry: string) => boolean)")]
  /// The ignored paths for the watcher.
  /// It can be a single path, a regular expression, an array mixing paths and
  /// regular expressions, or a predicate returning `true` for entries to ignore.
  pub ignored: Option<JsWatcherIgnored>,
}

#[napi]
pub struct NativeWatchResult {
  pub changed_files: Vec<String>,
  pub removed_files: Vec<String>,
}

/// One row of watchpack's `TimeInfoEntries`, flattened for napi: a file's
/// `Entry` carries all three times, a directory's `OnlySafeTimeEntry` only
/// `safe_time`, and an `ExistenceOnlyTimeEntry` sets `existence_only`.
#[napi(object)]
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTimeInfoEntry {
  pub path: String,
  pub existence_only: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub safe_time: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub timestamp: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accuracy: Option<f64>,
}

#[napi(object)]
#[derive(serde::Serialize)]
pub struct NativeTimeInfoTable {
  pub entries: Vec<NativeTimeInfoEntry>,
  pub missing: Vec<String>,
}

/// Owns the timestamp snapshot so either table can be converted after the watcher closes.
#[napi]
pub struct NativeTimeInfoEntries {
  file_timestamps: TimeInfoEntries,
  directory_timestamps: TimeInfoEntries,
}

#[napi]
impl NativeTimeInfoEntries {
  #[napi(getter, ts_return_type = "NativeTimeInfoTable")]
  pub fn file_timestamps<'env>(
    &mut self,
    env: &'env Env,
    this: This<'env>,
  ) -> napi::Result<Object<'env>> {
    cache_time_info_table(
      env,
      this,
      "fileTimestamps",
      std::mem::take(&mut self.file_timestamps),
    )
  }

  #[napi(getter, ts_return_type = "NativeTimeInfoTable")]
  pub fn directory_timestamps<'env>(
    &mut self,
    env: &'env Env,
    this: This<'env>,
  ) -> napi::Result<Object<'env>> {
    cache_time_info_table(
      env,
      this,
      "directoryTimestamps",
      std::mem::take(&mut self.directory_timestamps),
    )
  }
}

fn cache_time_info_table<'env>(
  env: &'env Env,
  mut this: This<'env>,
  name: &str,
  entries: TimeInfoEntries,
) -> napi::Result<Object<'env>> {
  let json = serde_json::to_string(&to_native_time_info_table(entries))
    .map_err(|error| napi::Error::from_reason(error.to_string()))?;
  let json_object: Object = env.get_global()?.get_named_property("JSON")?;
  let parse: Function<String, Object<'env>> = json_object.get_named_property("parse")?;
  let value = parse.call(json)?;
  this.define_properties(&[Property::new()
    .with_utf8_name(name)?
    .with_value(&value)
    .with_property_attributes(PropertyAttributes::Enumerable)])?;
  Ok(value)
}

fn to_native_time_info_table(entries: TimeInfoEntries) -> NativeTimeInfoTable {
  let missing_rows = {
    let mut missing_paths = FxHashSet::default();
    for (path, entry) in &entries {
      if matches!(entry, TimeInfoEntry::Null) {
        missing_paths.insert(path.as_str());
      } else {
        missing_paths.remove(path.as_str());
      }
    }
    entries
      .iter()
      .map(|(path, entry)| {
        matches!(entry, TimeInfoEntry::Null) && missing_paths.contains(path.as_str())
      })
      .collect::<Vec<_>>()
  };
  let mut table = NativeTimeInfoTable {
    entries: Vec::new(),
    missing: Vec::new(),
  };
  for ((path, entry), missing) in entries.into_iter().zip(missing_rows) {
    if matches!(entry, TimeInfoEntry::Null) {
      if missing {
        table.missing.push(path);
      }
      continue;
    }
    let mut row = NativeTimeInfoEntry {
      path,
      existence_only: false,
      safe_time: None,
      timestamp: None,
      accuracy: None,
    };
    match entry {
      TimeInfoEntry::Entry {
        safe_time,
        timestamp,
        accuracy,
      } => {
        row.safe_time = Some(safe_time as f64);
        row.timestamp = Some(timestamp as f64);
        row.accuracy = Some(accuracy as f64);
      }
      TimeInfoEntry::OnlySafeTimeEntry { safe_time } => {
        row.safe_time = Some(safe_time as f64);
      }
      TimeInfoEntry::ExistenceOnlyTimeEntry => row.existence_only = true,
      TimeInfoEntry::Null => unreachable!(),
    }
    table.entries.push(row);
  }
  table
}

/// A single, undelayed file system event delivered to the `callbackUndelayed`
/// callback. Passed as one object so napi-rs delivers it as a single JS
/// argument unambiguously (a tuple would arrive as an array).
#[napi(object)]
pub struct NativeWatchUndelayedEvent {
  pub kind: String,
  pub path: String,
  pub mtime: Option<Null>,
}

#[napi]
pub struct NativeWatcher {
  watcher: FsWatcher,
  closed: bool,
  delivery: Option<Arc<JsDeliveryStream>>,
}

fn timestamp_to_system_time(millis: u64) -> SystemTime {
  UNIX_EPOCH + Duration::from_millis(millis)
}

#[napi]
impl NativeWatcher {
  #[napi(constructor)]
  pub fn new(
    options: NativeWatcherOptions,
    virtual_file_store: Option<&JsVirtualFileStore>,
  ) -> Self {
    let input_fs: Arc<dyn WatchInputFileSystem> = match virtual_file_store {
      Some(store) => Arc::new(VirtualAwareInputFileSystem {
        store: store.store(),
      }),
      None => Arc::new(DiskInputFileSystem),
    };

    let watcher = FsWatcher::with_input_file_system(
      FsWatcherOptions {
        follow_symlinks: options.follow_symlinks.unwrap_or(false),
        poll_interval: options.poll_interval,
        aggregate_timeout: options.aggregate_timeout,
      },
      to_fs_watcher_ignored(options.ignored),
      input_fs,
    );

    Self {
      watcher,
      closed: false,
      delivery: None,
    }
  }

  #[napi]
  // Env is injected by N-API; the JavaScript watch signature is unchanged.
  #[allow(clippy::too_many_arguments)]
  pub fn watch(
    &mut self,
    env: Env,
    files: (Vec<String>, Vec<String>),
    directories: (Vec<String>, Vec<String>),
    missing: (Vec<String>, Vec<String>),
    start_time: BigInt,
    #[napi(ts_arg_type = "(err: Error | null, result: NativeWatchResult) => void")]
    callback: Function<'static>,
    #[napi(ts_arg_type = "(event: NativeWatchUndelayedEvent) => void")]
    callback_undelayed: Function<'static>,
  ) -> napi::Result<()> {
    if self.closed {
      return Err(napi::Error::from_reason(
        "The native watcher has been closed, cannot watch again.",
      ));
    }

    let delivery = match &self.delivery {
      Some(delivery) => Arc::clone(delivery),
      None => {
        let delivery = Arc::new(JsDeliveryStream::new(&env)?);
        self.delivery = Some(Arc::clone(&delivery));
        delivery
      }
    };
    let callbacks = Arc::new(JsCallbacks {
      aggregate: callback.create_ref()?,
      undelayed: callback_undelayed.create_ref()?,
      pending: Mutex::default(),
    });
    let js_event_handler = JsEventHandler {
      delivery: Arc::clone(&delivery),
      callbacks: Arc::clone(&callbacks),
    };
    let js_event_handler_undelayed = JsEventHandler {
      delivery,
      callbacks,
    };

    let start_time = start_time.get_u64().1;

    // `FsWatcher::watch` has already enqueued the request by the time it
    // returns; the future only signals "applied", so dropping it cancels
    // nothing.
    #[allow(clippy::let_underscore_future)]
    let _ = self.watcher.watch(
      to_tuple_path_iterator(files),
      to_tuple_path_iterator(directories),
      to_tuple_path_iterator(missing),
      timestamp_to_system_time(start_time),
      Box::new(js_event_handler),
      Box::new(js_event_handler_undelayed),
    );

    Ok(())
  }

  #[napi(ts_type = "(kind: 'change' | 'remove' | 'create', path: string): void")]
  pub fn trigger_event(&self, kind: String, path: String) {
    if let Some(kind) = match kind.as_str() {
      "change" => Some(FsEventKind::Change),
      "remove" => Some(FsEventKind::Remove),
      "create" => Some(FsEventKind::Create),
      _ => None,
    } {
      self.watcher.trigger_event(&InternedPath::from(path), kind);
    }
  }

  #[napi(ts_return_type = "Promise<void>")]
  pub fn close<'env>(&mut self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
    self.closed = true;
    // Handler references keep the stream alive until the ordered close aborts
    // both executor tasks. Already queued messages retain their own callbacks.
    self.delivery.take();

    // Call outside the async block: the synchronous enqueue keeps close
    // ordered behind preceding `watch` calls.
    let closing = self.watcher.close();

    rspack_napi::runtime::promise_from_future(env, async move {
      closing
        .await
        .map_err(|e| napi::Error::from_reason(e.to_string()))
    })
  }

  /// watchpack's `aggregatedChanges` / `aggregatedRemovals`: the events that
  /// arrived since the last aggregated batch (while paused), read without
  /// draining them.
  #[napi]
  pub fn peek_aggregated(&self) -> NativeWatchResult {
    let (changed_files, removed_files) = self.watcher.peek_aggregated();
    NativeWatchResult {
      changed_files: changed_files.into_iter().collect(),
      removed_files: removed_files.into_iter().collect(),
    }
  }

  /// watchpack's `getAggregated`: the same events, drained, for the build
  /// that folds them in.
  #[napi]
  pub fn get_aggregated(&self) -> NativeWatchResult {
    let (changed_files, removed_files) = self.watcher.take_aggregated();
    NativeWatchResult {
      changed_files: changed_files.into_iter().collect(),
      removed_files: removed_files.into_iter().collect(),
    }
  }

  /// watchpack's `collectTimeInfoEntries`, over every registered path.
  #[napi]
  pub fn collect_time_info_entries(&self) -> NativeTimeInfoEntries {
    let (file_timestamps, directory_timestamps) = self.watcher.collect_time_info_entries();
    NativeTimeInfoEntries {
      file_timestamps,
      directory_timestamps,
    }
  }

  #[napi]
  pub fn pause(&self) -> napi::Result<()> {
    self
      .watcher
      .pause()
      .map_err(|e| napi::Error::from_reason(e.to_string()))?;

    Ok(())
  }
}

fn to_tuple_path_iterator(
  tuple: (Vec<String>, Vec<String>),
) -> (
  impl Iterator<Item = InternedPath>,
  impl Iterator<Item = InternedPath>,
) {
  (
    tuple.0.into_iter().map(InternedPath::from),
    tuple.1.into_iter().map(InternedPath::from),
  )
}

// A single stream survives watch() callback replacement. Each queued message
// retains the callbacks of the generation that produced it.
type DeliveryFunction = napi::threadsafe_function::ThreadsafeFunction<
  JsDelivery,
  (),
  JsDispatchArgs,
  Status,
  false,
  false,
  0,
>;

struct JsCallbacks {
  aggregate: FunctionRef<Unknown<'static>, Unknown<'static>>,
  undelayed: FunctionRef<Unknown<'static>, Unknown<'static>>,
  pending: Mutex<PendingAggregate>,
}

#[derive(Default)]
struct PendingAggregate {
  sequence: u64,
  changed_files: FxHashSet<String>,
  removed_files: FxHashSet<String>,
}

enum JsDelivery {
  Aggregate(Arc<JsCallbacks>, u64),
  Error(Arc<JsCallbacks>, napi::Error),
  Undelayed(Arc<JsCallbacks>, NativeWatchUndelayedEvent),
}

// Convert only the callback and its arguments; never invoke user code here.
struct JsDispatchArgs(JsDelivery);

impl JsValuesTupleIntoVec for JsDispatchArgs {
  fn into_vec(self, raw_env: napi::sys::napi_env) -> napi::Result<Vec<napi::sys::napi_value>> {
    let env = Env::from_raw(raw_env);
    let args = match self.0 {
      JsDelivery::Aggregate(callbacks, sequence) => {
        let (changed_files, removed_files) = {
          let mut pending = callbacks
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
          // Only the tail entry takes the sets. Earlier entries become no-ops.
          if pending.sequence != sequence {
            return Ok(Vec::new());
          }
          (
            std::mem::take(&mut pending.changed_files),
            std::mem::take(&mut pending.removed_files),
          )
        };
        let result = NativeWatchResult {
          changed_files: changed_files.into_iter().collect(),
          removed_files: removed_files.into_iter().collect(),
        };
        let callback = callbacks.aggregate.borrow_back(&env)?;
        (callback, true, Either::A(Null), Either3::A(result))
      }
      JsDelivery::Error(callbacks, error) => {
        let callback = callbacks.aggregate.borrow_back(&env)?;
        (callback, true, Either::B(error), Either3::C(()))
      }
      JsDelivery::Undelayed(callbacks, event) => {
        let callback = callbacks.undelayed.borrow_back(&env)?;
        (callback, false, Either::A(Null), Either3::B(event))
      }
    };
    FnArgs::from(args).into_vec(raw_env)
  }
}

struct JsDeliveryStream {
  inner: DeliveryFunction,
}

impl JsDeliveryStream {
  fn new(env: &Env) -> napi::Result<Self> {
    // A fixed, trusted expression: no user source, module lookup, or global
    // mutation. Keep user invocation in JS so *any* thrown value follows the
    // TSFN's original pending-exception path without Rust Error conversion.
    let dispatch: Function<'_, (), ()> = env.run_script(
      "(callback, aggregate, error, value) => { if (callback) aggregate ? callback(error, value) : callback(value); }",
    )?;
    let inner = dispatch
      .build_threadsafe_function::<JsDelivery>()
      .callee_handled::<false>()
      .weak::<false>()
      // Nonblocking with no queue bound: a blocked JS thread cannot cause
      // QueueFull to silently discard a raw event or an aggregate snapshot.
      .max_queue_size::<0>()
      .build_callback(
        |ctx: napi::threadsafe_function::ThreadSafeCallContext<JsDelivery>| {
          Ok(JsDispatchArgs(ctx.value))
        },
      )?;
    Ok(Self { inner })
  }

  fn send(&self, event: JsDelivery) -> rspack_error::Result<()> {
    let status = self.inner.call(
      event,
      napi::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
    );
    match status {
      Status::Ok => Ok(()),
      // JS environment teardown cannot accept more callbacks. Return an error
      // to stop raw delivery for this batch; never retry against a closing env.
      Status::Closing => Err(rspack_error::error!(
        "Native watcher JavaScript delivery is closing"
      )),
      other => Err(rspack_error::error!(
        "Native watcher JavaScript delivery failed: {other:?}"
      )),
    }
  }
}

struct JsEventHandler {
  delivery: Arc<JsDeliveryStream>,
  callbacks: Arc<JsCallbacks>,
}

impl rspack_watcher::EventAggregateHandler for JsEventHandler {
  fn on_event_handle(
    &self,
    changed_files: rspack_util::fx_hash::FxHashSet<String>,
    deleted_files: rspack_util::fx_hash::FxHashSet<String>,
  ) {
    let mut pending = self
      .callbacks
      .pending
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pending.changed_files.is_empty() && pending.removed_files.is_empty() {
      pending.changed_files = changed_files;
      pending.removed_files = deleted_files;
    } else {
      for path in changed_files {
        pending.removed_files.remove(&path);
        pending.changed_files.insert(path);
      }
      for path in deleted_files {
        pending.changed_files.remove(&path);
        pending.removed_files.insert(path);
      }
    }
    let next = pending.sequence + 1;
    // Queue at the tail so every preceding raw event runs before this aggregate.
    // Keep the lock through send so another aggregate cannot overtake this one.
    match self
      .delivery
      .send(JsDelivery::Aggregate(Arc::clone(&self.callbacks), next))
    {
      Ok(()) => pending.sequence = next,
      Err(error) => tracing::debug!("{error}"),
    }
  }

  fn on_error(&self, error: rspack_error::Error) {
    if let Err(error) = self.delivery.send(JsDelivery::Error(
      Arc::clone(&self.callbacks),
      napi::Error::from_reason(format!("Watcher error: {error}")),
    )) {
      tracing::debug!("{error}");
    }
  }
}

impl rspack_watcher::EventHandler for JsEventHandler {
  fn on_change(&self, changed_file: String) -> rspack_error::Result<()> {
    self.delivery.send(JsDelivery::Undelayed(
      Arc::clone(&self.callbacks),
      NativeWatchUndelayedEvent {
        kind: "change".to_string(),
        path: changed_file,
        mtime: None,
      },
    ))
  }

  fn on_delete(&self, deleted_file: String) -> rspack_error::Result<()> {
    self.delivery.send(JsDelivery::Undelayed(
      Arc::clone(&self.callbacks),
      NativeWatchUndelayedEvent {
        kind: "remove".to_string(),
        path: deleted_file,
        mtime: None,
      },
    ))
  }

  fn on_context_remove(&self, removed_file: String) -> rspack_error::Result<()> {
    self.delivery.send(JsDelivery::Undelayed(
      Arc::clone(&self.callbacks),
      NativeWatchUndelayedEvent {
        kind: "change".to_string(),
        path: removed_file,
        mtime: Some(Null),
      },
    ))
  }
}
