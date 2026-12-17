use std::{
  future::pending,
  sync::{Arc, Mutex},
};

use rspack_error::Result;
use rspack_util::fx_hash::FxHashSet as HashSet;
use tokio::{
  sync::mpsc::UnboundedReceiver,
  time::{Duration, Instant, sleep_until},
};

use crate::{EventAggregateHandler, EventHandler, FsEvent, FsEventKind, ResolvedEvents};

const DEFAULT_AGGREGATE_TIMEOUT: u32 = 50;

/// Shared with the synchronous JS getters, including while aggregation is paused.
pub(super) type Aggregated = Arc<Mutex<FilesData>>;

#[derive(Default)]
pub(super) struct FilesData {
  pub changed: HashSet<String>,
  pub deleted: HashSet<String>,
}

impl FilesData {
  fn is_empty(&self) -> bool {
    self.changed.is_empty() && self.deleted.is_empty()
  }

  fn record(&mut self, events: &[FsEvent]) {
    for event in events {
      let path = event.path.as_str();
      match event.kind {
        FsEventKind::Change | FsEventKind::Create => {
          self.deleted.remove(path);
          self.changed.insert(path.to_owned());
        }
        FsEventKind::Remove => {
          self.changed.remove(path);
          self.deleted.insert(path.to_owned());
        }
      }
    }
  }
}

pub(super) struct Handlers {
  pub aggregate: Box<dyn EventAggregateHandler + Send>,
  pub event: Box<dyn EventHandler + Send>,
}

impl Handlers {
  fn deliver(&self, events: ResolvedEvents) {
    for event in events.raw.into_iter().chain(events.recovered) {
      let path = event.path.as_str().to_owned();
      let result = match event.kind {
        FsEventKind::Change | FsEventKind::Create => self.event.on_change(path),
        FsEventKind::Remove => self.event.on_delete(path),
      };
      if let Err(error) = result {
        self.aggregate.on_error(error);
      }
    }
    if let Some(path) = events.context_removal
      && let Err(error) = self.event.on_context_remove(path.as_str().to_owned())
    {
      self.aggregate.on_error(error);
    }
  }
}

pub(super) enum Ctrl {
  Resume(Handlers),
  Pause,
  Close,
}

enum State {
  Paused,
  Idle,
  Waiting { deadline: Instant },
}

impl State {
  async fn wait(&self) {
    match self {
      Self::Waiting { deadline } => sleep_until(*deadline).await,
      Self::Idle | Self::Paused => pending().await,
    }
  }
}

pub(super) struct Executor {
  events: UnboundedReceiver<ResolvedEvents>,
  ctrl: UnboundedReceiver<Result<Ctrl>>,
  timeout: Duration,
  pub files_data: Aggregated,
  #[cfg(feature = "testing")]
  pub trace: crate::testing::ExecutorTrace,
}

impl Executor {
  pub fn new(
    events: UnboundedReceiver<ResolvedEvents>,
    ctrl: UnboundedReceiver<Result<Ctrl>>,
    timeout: Option<u32>,
  ) -> Self {
    Self {
      events,
      ctrl,
      timeout: Duration::from_millis(timeout.unwrap_or(DEFAULT_AGGREGATE_TIMEOUT).into()),
      files_data: Default::default(),
      #[cfg(feature = "testing")]
      trace: Default::default(),
    }
  }

  pub async fn run(mut self) {
    let mut state = State::Paused;
    let mut handlers = None;

    loop {
      tokio::select! {
        biased;
        // Apply pending controls before firing a timer or accepting more events.
        ctrl = self.ctrl.recv() => match ctrl {
          Some(Ok(Ctrl::Resume(next))) => {
            handlers = Some(next);
            state = if self.files_data.lock().expect("aggregated sets poisoned").is_empty() {
              State::Idle
            } else {
              State::Waiting { deadline: Instant::now() + self.timeout }
            };
          }
          Some(Ok(Ctrl::Pause)) => state = State::Paused,
          Some(Ok(Ctrl::Close)) | None => break,
          Some(Err(error)) => if let Some(handlers) = &handlers {
            handlers.aggregate.on_error(error);
          },
        },
        _ = state.wait() => {
          state = State::Idle;
          let files = self.take_batch();
          if !files.is_empty() {
            let handlers = handlers.as_ref().expect("waiting requires handlers");
            handlers.aggregate.on_event_handle(files.changed, files.deleted);
          }
        }
        events = self.events.recv(), if handlers.is_some() => {
          let Some(events) = events else { break };
          self.accept(&events.dependencies, &mut state);
          handlers.as_ref().expect("handlers installed").deliver(events);
        }
      }
    }
  }

  fn accept(&self, events: &[FsEvent], state: &mut State) {
    if events.is_empty() {
      return;
    }
    let mut files = self.files_data.lock().expect("aggregated sets poisoned");
    files.record(events);
    if matches!(state, State::Paused) {
      return;
    }

    let at = Instant::now();
    *state = State::Waiting {
      deadline: at + self.timeout,
    };
    #[cfg(feature = "testing")]
    self.trace.lock().expect("executor trace poisoned").push(
      crate::testing::ExecutorEvent::Accepted {
        at: at.into_std(),
        events: events
          .iter()
          .map(|event| (event.path.as_str().to_owned(), event.kind))
          .collect(),
      },
    );
  }

  fn take_batch(&self) -> FilesData {
    let mut files = self.files_data.lock().expect("aggregated sets poisoned");
    #[cfg(feature = "testing")]
    if !files.is_empty() {
      self.trace.lock().expect("executor trace poisoned").push(
        crate::testing::ExecutorEvent::Aggregated {
          at: Instant::now().into_std(),
          changed_files: files.changed.clone(),
          deleted_files: files.deleted.clone(),
        },
      );
    }
    std::mem::take(&mut *files)
  }
}
