use std::{
  collections::VecDeque,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  time::{Duration, Instant},
};

use rspack_util::fx_hash::FxHashSet as HashSet;

use super::{EventAggregateHandler, EventHandler, FsEventKind};
use crate::{EventBatch, RawEventKind, RawEventList, ResolvedEvents};

const DEFAULT_AGGREGATE_TIMEOUT: u32 = 50;

/// watchpack's `aggregatedChanges` / `aggregatedRemovals`: the events that
/// have arrived since the last aggregated batch was delivered. Guarded by a
/// synchronous mutex so a paused watcher can be drained from JS.
#[derive(Debug, Default)]
pub(crate) struct FilesData {
  pub(crate) changed: HashSet<String>,
  pub(crate) deleted: HashSet<String>,
}

impl FilesData {
  fn is_empty(&self) -> bool {
    self.changed.is_empty() && self.deleted.is_empty()
  }
}

pub(crate) type Aggregated = Arc<std::sync::Mutex<FilesData>>;

struct ActiveHandlers {
  aggregate: Box<dyn EventAggregateHandler + Send>,
  event: Box<dyn EventHandler + Send>,
}

enum PendingDelivery {
  Error(rspack_error::Error),
  Raw(RawEventList, EventBatch),
}

/// Single-threaded event aggregator and dispatcher driven inside the watcher
/// actor loop. Tracks changed/deleted sets, delivers raw events immediately,
/// and coalesces dependency batches behind one reusable aggregate timer.
pub(crate) struct Aggregator {
  aggregate_timeout: Duration,
  files_data: Aggregated,
  paused: Arc<AtomicBool>,
  handlers: Option<ActiveHandlers>,
  pending_deliveries: VecDeque<PendingDelivery>,
  timer: Option<crate::timer::Sleep>,
  timer_armed: bool,
  #[cfg(feature = "testing")]
  trace: crate::testing::ExecutorTrace,
}

impl Aggregator {
  pub(crate) fn new(aggregate_timeout: Option<u32>, paused: Arc<AtomicBool>) -> Self {
    let timeout_ms = u64::from(aggregate_timeout.unwrap_or(DEFAULT_AGGREGATE_TIMEOUT));
    Self {
      aggregate_timeout: Duration::from_millis(timeout_ms),
      files_data: Default::default(),
      paused,
      handlers: None,
      pending_deliveries: VecDeque::new(),
      timer: None,
      timer_armed: false,
      #[cfg(feature = "testing")]
      trace: Default::default(),
    }
  }

  /// The pending aggregated sets, shared with [`crate::FsWatcher`].
  pub(crate) fn aggregated(&self) -> Aggregated {
    Arc::clone(&self.files_data)
  }

  #[cfg(feature = "testing")]
  pub(crate) fn trace(&self) -> crate::testing::ExecutorTrace {
    Arc::clone(&self.trace)
  }

  /// Detach active handlers without changing `paused`.
  pub(crate) fn detach_handlers(&mut self) {
    self.handlers = None;
    self.disarm_timer();
  }

  /// Install new handlers, unpause, flush buffered deliveries, and re-arm the
  /// timer if events accumulated while paused.
  pub(crate) fn attach_handlers(
    &mut self,
    aggregate: Box<dyn EventAggregateHandler + Send>,
    event: Box<dyn EventHandler + Send>,
  ) {
    self.paused.store(false, Ordering::Relaxed);
    self.disarm_timer();
    self.handlers = Some(ActiveHandlers { aggregate, event });

    while let Some(item) = self.pending_deliveries.pop_front() {
      let Some(handlers) = &self.handlers else {
        break;
      };
      match item {
        PendingDelivery::Error(error) => handlers.aggregate.on_error(error),
        PendingDelivery::Raw(raw, recovered) => dispatch_raw(&*handlers.event, raw, recovered),
      }
    }

    if !self.paused.load(Ordering::Relaxed)
      && !self
        .files_data
        .lock()
        .expect("aggregated sets poisoned")
        .is_empty()
    {
      self.arm_timer(Instant::now() + self.aggregate_timeout);
    }
  }

  pub(crate) fn report_error(&mut self, error: rspack_error::Error) {
    if let Some(handlers) = &self.handlers {
      handlers.aggregate.on_error(error);
    } else {
      self
        .pending_deliveries
        .push_back(PendingDelivery::Error(error));
    }
  }

  pub(crate) fn push(&mut self, events: ResolvedEvents) {
    let mut arm_deadline = None;
    if !events.dependencies.is_empty() {
      let mut files = self.files_data.lock().expect("aggregated sets poisoned");
      for event in &events.dependencies {
        let path = event.path.as_str().to_owned();
        match event.kind {
          FsEventKind::Change | FsEventKind::Create => {
            files.deleted.remove(&path);
            files.changed.insert(path);
          }
          FsEventKind::Remove => {
            files.changed.remove(&path);
            files.deleted.insert(path);
          }
        }
      }
      // Like Watchpack, only changes received while unpaused restart the wait.
      // An empty batch (e.g. an unwatched path removed under the watch root)
      // must not delay a pending batch.
      if !self.paused.load(Ordering::Relaxed) {
        let at = Instant::now();
        #[cfg(feature = "testing")]
        self.trace.lock().expect("executor trace poisoned").push(
          crate::testing::ExecutorEvent::Accepted {
            at,
            events: events
              .dependencies
              .iter()
              .map(|event| (event.path.as_str().to_owned(), event.kind))
              .collect(),
          },
        );
        if self.handlers.is_some() {
          arm_deadline = Some(at + self.aggregate_timeout);
        }
      }
    }

    self.deliver_raw(events.raw, events.recovered);

    if let Some(deadline) = arm_deadline
      && !self.paused.load(Ordering::Relaxed)
    {
      self.arm_timer(deadline);
    }
  }

  pub(crate) fn drain_from(&mut self, engine: &mut crate::graph::WatcherEngine) {
    while let Some(batch) = engine.resolved_events.pop_front() {
      self.push(batch);
    }
  }

  pub(crate) fn is_armed(&self) -> bool {
    self.timer_armed && self.handlers.is_some()
  }

  pub(crate) async fn wait_timer(&mut self) -> std::io::Result<()> {
    match &mut self.timer {
      Some(timer) if self.timer_armed => timer.wait().await,
      _ => std::future::pending().await,
    }
  }

  pub(crate) fn on_timer_fired(&mut self, result: std::io::Result<()>) {
    self.disarm_timer();
    if let Err(err) = result {
      self.report_error(rspack_error::error!(
        "Failed to initialize watcher timer: {err}"
      ));
      return;
    }
    if self.paused.load(Ordering::Relaxed) {
      return;
    }

    let files = {
      let mut files = self.files_data.lock().expect("aggregated sets poisoned");
      if files.is_empty() {
        return;
      }
      #[cfg(feature = "testing")]
      self.trace.lock().expect("executor trace poisoned").push(
        crate::testing::ExecutorEvent::Aggregated {
          at: Instant::now(),
          changed_files: files.changed.clone(),
          deleted_files: files.deleted.clone(),
        },
      );
      std::mem::take(&mut *files)
    };

    if let Some(handlers) = &self.handlers {
      handlers
        .aggregate
        .on_event_handle(files.changed, files.deleted);
    }
  }

  pub(crate) fn close(&mut self) {
    self.handlers = None;
    self.pending_deliveries.clear();
    self.timer_armed = false;
    self.timer = None;
  }

  fn deliver_raw(&mut self, raw: RawEventList, recovered: EventBatch) {
    if raw.is_empty() && recovered.is_empty() {
      return;
    }
    if let Some(handlers) = &self.handlers {
      dispatch_raw(&*handlers.event, raw, recovered);
    } else {
      self
        .pending_deliveries
        .push_back(PendingDelivery::Raw(raw, recovered));
    }
  }

  fn arm_timer(&mut self, deadline: Instant) {
    match &mut self.timer {
      Some(timer) => timer.reset(deadline),
      None => self.timer = Some(crate::timer::sleep_until(deadline)),
    }
    self.timer_armed = true;
  }

  fn disarm_timer(&mut self) {
    self.timer_armed = false;
    if let Some(timer) = &mut self.timer {
      timer.reset(Instant::now());
    }
  }
}

fn dispatch_raw(event_handler: &dyn EventHandler, raw: RawEventList, recovered: EventBatch) {
  for event in raw {
    let path = event.path.as_str().to_owned();
    let result = match event.kind {
      RawEventKind::Change | RawEventKind::Create => event_handler.on_change(path),
      RawEventKind::Remove => event_handler.on_delete(path),
      RawEventKind::ContextRemove => event_handler.on_context_remove(path),
    };
    if result.is_err() {
      return;
    }
  }
  for event in recovered {
    let path = event.path.as_str().to_owned();
    let result = match event.kind {
      FsEventKind::Change | FsEventKind::Create => event_handler.on_change(path),
      FsEventKind::Remove => event_handler.on_delete(path),
    };
    if result.is_err() {
      return;
    }
  }
}
