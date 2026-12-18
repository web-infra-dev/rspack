use std::{
  collections::VecDeque,
  sync::{Arc, Mutex},
  time::SystemTime,
};

use rspack_paths::{InternedPath, InternedPathMap};
use tokio::sync::{mpsc, oneshot};

use crate::{
  EventAggregateHandler, EventHandler, FsEvent, FsEventKind, FsWatcherOptions, ResolvedEvents,
  USE_DIRECTORY_WATCHES, WATCHER_UNAVAILABLE, WatchPattern,
  analyzer::{Analyzer, RecommendedAnalyzer},
  event_source::{OsEvent, SharedEventSource, native::NativeEventSource},
  events::{EventOrigin, process_watch_event},
  executor::Executor,
  paths::{LogicalPath, TargetPathMap},
  scan,
  subscriptions::{self, AttachEvent, SubscriptionState},
  watcher_manager::WatcherManager,
};

#[derive(Clone)]
pub(crate) struct WeakActorTx(mpsc::WeakUnboundedSender<ActorMsg>);

impl WeakActorTx {
  pub(crate) fn new(tx: &mpsc::UnboundedSender<ActorMsg>) -> Self {
    Self(tx.downgrade())
  }

  pub(crate) fn send(&self, msg: ActorMsg) -> bool {
    self.0.upgrade().is_some_and(|tx| tx.send(msg).is_ok())
  }
}

pub(crate) struct WatchRequest {
  pub(crate) files: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) directories: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) missing: (Vec<InternedPath>, Vec<InternedPath>),
  pub(crate) start_time: SystemTime,
  pub(crate) event_aggregate_handler: Box<dyn EventAggregateHandler + Send>,
  pub(crate) event_handler: Box<dyn EventHandler + Send>,
  pub(crate) done: oneshot::Sender<()>,
}

pub(crate) enum ActorMsg {
  Watch(Box<WatchRequest>),
  RefreshFileLink {
    path: InternedPath,
    is_symlink: bool,
    done: oneshot::Sender<bool>,
  },
  Close {
    done: oneshot::Sender<rspack_error::Result<()>>,
  },
  Os(OsEvent),
  TriggerInjected {
    path: InternedPath,
    kind: FsEventKind,
  },
  CollectTimeInfo {
    reply: std::sync::mpsc::SyncSender<(crate::TimeInfoEntries, crate::TimeInfoEntries)>,
  },
  IndexSizes {
    reply: std::sync::mpsc::SyncSender<(usize, usize)>,
  },
  #[cfg(feature = "testing")]
  Inspect(Box<dyn FnOnce(&SubscriptionState) + Send>),
  ControlDone(Box<ControlRunner>),
}

enum ControlOp {
  Watch(Box<WatchRequest>),
  RefreshFileLink {
    path: InternedPath,
    is_symlink: bool,
    done: oneshot::Sender<bool>,
  },
}

enum EventWork {
  Process {
    event: FsEvent,
    origin: EventOrigin,
    retargeted_links: Box<[LogicalPath]>,
  },
  Attached(AttachEvent),
}

pub(crate) struct ControlRunner {
  pending_file_links: InternedPathMap<subscriptions::SubscriptionDelta>,
  state: Arc<SubscriptionState>,
  event_source: SharedEventSource,
  executor: Executor,
  analyzer: Arc<RecommendedAnalyzer>,
  event_tx: mpsc::UnboundedSender<EventWork>,
}

pub(crate) fn spawn_actor_thread(
  options: &FsWatcherOptions,
  state: Arc<SubscriptionState>,
  executor: Executor,
  actor_tx: WeakActorTx,
  mut actor_rx: mpsc::UnboundedReceiver<ActorMsg>,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
) -> std::thread::JoinHandle<()> {
  let sink_tx = actor_tx.clone();
  let sink = Arc::new(move |ev: OsEvent| {
    sink_tx.send(ActorMsg::Os(ev));
  });
  let event_source: SharedEventSource = Arc::new(Mutex::new(Box::new(NativeEventSource::new(
    options.poll_interval,
    sink,
  ))));

  std::thread::Builder::new()
    .name("rspack-fs-watcher".to_string())
    .spawn(move || {
      let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("create watcher runtime");

      let close_dones = runtime.block_on(async move {
        let analyzer = Arc::new(RecommendedAnalyzer::default());
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let mut event_task = Some(tokio::spawn(run_event_loop(
          event_rx,
          Arc::clone(&state.manager),
          Arc::clone(&analyzer),
          Arc::clone(&event_source),
          resolved_tx,
        )));
        let mut control_runner = Some(ControlRunner {
          pending_file_links: Default::default(),
          state: Arc::clone(&state),
          event_source: Arc::clone(&event_source),
          executor,
          analyzer: Arc::clone(&analyzer),
          event_tx: event_tx.clone(),
        });
        let mut active_control: Option<tokio::task::JoinHandle<()>> = None;
        let mut pending_ops: VecDeque<ControlOp> = VecDeque::new();
        let mut close_dones: Vec<oneshot::Sender<rspack_error::Result<()>>> = Vec::new();

        while let Some(msg) = actor_rx.recv().await {
          match msg {
            ActorMsg::Watch(req) => {
              enqueue_control(
                ControlOp::Watch(req),
                &mut control_runner,
                &mut active_control,
                &mut pending_ops,
                &actor_tx,
              );
            }
            ActorMsg::RefreshFileLink {
              path,
              is_symlink,
              done,
            } => {
              enqueue_control(
                ControlOp::RefreshFileLink {
                  path,
                  is_symlink,
                  done,
                },
                &mut control_runner,
                &mut active_control,
                &mut pending_ops,
                &actor_tx,
              );
            }
            ActorMsg::ControlDone(runner) => {
              active_control = None;
              if let Some(next_op) = pending_ops.pop_front() {
                start_control(next_op, *runner, &mut active_control, &actor_tx);
              } else {
                control_runner = Some(*runner);
              }
            }
            ActorMsg::Os(ev) => match ev {
              OsEvent::Path {
                event,
                appeared,
                invalidate_analyzer,
              } => {
                if invalidate_analyzer {
                  analyzer.invalidate_path(&event.path);
                }
                let _ = event_tx.send(EventWork::Process {
                  event,
                  origin: EventOrigin::Disk { appeared },
                  retargeted_links: Box::default(),
                });
              }
              OsEvent::RescanAll => {
                analyzer.invalidate_all();
              }
            },
            ActorMsg::TriggerInjected { path, kind } => {
              analyzer.invalidate_path(&path);
              let _ = event_tx.send(EventWork::Process {
                event: FsEvent::new(path, kind),
                origin: EventOrigin::Injected,
                retargeted_links: Box::default(),
              });
            }
            ActorMsg::CollectTimeInfo { reply } => {
              let _ = reply.send(state.manager.collect_time_info_entries());
            }
            ActorMsg::IndexSizes { reply } => {
              let _ = reply.send(state.index_sizes());
            }
            #[cfg(feature = "testing")]
            ActorMsg::Inspect(inspect) => {
              inspect(&state);
            }
            ActorMsg::Close { done } => {
              close_dones.push(done);
              actor_rx.close();
              while let Ok(rem) = actor_rx.try_recv() {
                reject_or_collect_close(rem, &mut close_dones);
              }
              break;
            }
          }
        }

        for queued in pending_ops {
          reject_control_op(queued);
        }
        drop(event_tx);
        shutdown_actor(
          &state,
          &event_source,
          &mut active_control,
          &mut control_runner,
          &mut event_task,
        )
        .await;

        close_dones
      });

      // Drop runtime before notifying close waiters so spawned tasks and
      // callbacks (such as IgnoredMatcher) are released once close().await resolves.
      drop(runtime);
      for done in close_dones {
        let _ = done.send(Ok(()));
      }
    })
    .expect("spawn watcher thread")
}

fn enqueue_control(
  op: ControlOp,
  control_runner: &mut Option<ControlRunner>,
  active_control: &mut Option<tokio::task::JoinHandle<()>>,
  pending_ops: &mut VecDeque<ControlOp>,
  actor_tx: &WeakActorTx,
) {
  if let Some(runner) = control_runner.take() {
    start_control(op, runner, active_control, actor_tx);
  } else {
    pending_ops.push_back(op);
  }
}

fn start_control(
  op: ControlOp,
  mut runner: ControlRunner,
  active_control: &mut Option<tokio::task::JoinHandle<()>>,
  actor_tx: &WeakActorTx,
) {
  let finish_tx = actor_tx.clone();
  *active_control = Some(tokio::spawn(async move {
    runner.run(op).await;
    finish_tx.send(ActorMsg::ControlDone(Box::new(runner)));
  }));
}

fn reject_control_op(op: ControlOp) {
  match op {
    ControlOp::Watch(req) => {
      req
        .event_aggregate_handler
        .on_error(rspack_error::error!("{WATCHER_UNAVAILABLE}"));
      drop(req.done);
    }
    ControlOp::RefreshFileLink { done, .. } => {
      let _ = done.send(false);
    }
  }
}

fn reject_or_collect_close(
  msg: ActorMsg,
  close_dones: &mut Vec<oneshot::Sender<rspack_error::Result<()>>>,
) {
  match msg {
    ActorMsg::Watch(req) => reject_control_op(ControlOp::Watch(req)),
    ActorMsg::RefreshFileLink { done, .. } => {
      let _ = done.send(false);
    }
    ActorMsg::Close { done } => close_dones.push(done),
    _ => {}
  }
}

async fn shutdown_actor(
  state: &SubscriptionState,
  event_source: &SharedEventSource,
  active_control: &mut Option<tokio::task::JoinHandle<()>>,
  control_runner: &mut Option<ControlRunner>,
  event_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
  state.manager.close();
  event_source.lock().expect("lock event source").close();
  if let Some(handle) = active_control.take() {
    handle.abort();
    let _ = handle.await;
  }
  if let Some(mut runner) = control_runner.take() {
    runner.executor.close().await;
  }
  if let Some(handle) = event_task.take() {
    handle.abort();
    let _ = handle.await;
  }
}

async fn run_event_loop(
  mut event_rx: mpsc::UnboundedReceiver<EventWork>,
  manager: Arc<WatcherManager>,
  analyzer: Arc<RecommendedAnalyzer>,
  event_source: SharedEventSource,
  resolved_tx: mpsc::UnboundedSender<ResolvedEvents>,
) {
  let event_source = (USE_DIRECTORY_WATCHES || manager.follow_symlinks).then_some(event_source);
  while let Some(work) = event_rx.recv().await {
    if manager.is_closed() {
      break;
    }
    match work {
      EventWork::Process {
        event,
        origin,
        retargeted_links,
      } => {
        if let Some(resolved) = process_watch_event(
          &manager,
          analyzer.as_ref(),
          &event,
          origin,
          event_source.as_ref(),
          &retargeted_links,
        )
        .await
        {
          let _ = resolved_tx.send(resolved);
        }
      }
      EventWork::Attached(AttachEvent { dep, raw }) => {
        let dep = dep.into_interned();
        analyzer.invalidate_path(&dep);
        if raw.path != dep {
          analyzer.invalidate_path(&raw.path);
        }
        let _ = resolved_tx.send(ResolvedEvents {
          dependencies: vec![FsEvent::new(dep, raw.kind)],
          raw: vec![raw],
          recovered: Vec::new(),
          context_removal: None,
        });
      }
    }
  }
}

fn merge_watch_patterns(
  explicit: Vec<WatchPattern>,
  nested_dirs: Vec<InternedPath>,
) -> impl Iterator<Item = WatchPattern> {
  explicit
    .into_iter()
    .chain(nested_dirs.into_iter().map(|path| WatchPattern {
      path,
      mode: notify::RecursiveMode::NonRecursive,
    }))
}

impl ControlRunner {
  async fn run(&mut self, op: ControlOp) {
    match op {
      ControlOp::Watch(req) => {
        self.watch(*req).await;
      }
      ControlOp::RefreshFileLink {
        path,
        is_symlink,
        done,
      } => {
        let changed = self.refresh_file_link(path, is_symlink).await;
        let _ = done.send(changed);
      }
    }
  }

  async fn refresh_file_link(&mut self, path: InternedPath, is_symlink: bool) -> bool {
    let delta = match self.state.refresh_file_link(&path, is_symlink).await {
      Some(delta) => delta,
      None => {
        let Some(pending) = self.pending_file_links.remove(&path) else {
          return false;
        };
        self.state.reset();
        pending
      }
    };
    if let Err(error) = self.sync_event_source() {
      self.pending_file_links.insert(path, delta);
      self.executor.report_error(error);
      return false;
    }
    self.dispatch_delta_followups(delta).await;
    true
  }

  async fn watch(&mut self, req: WatchRequest) {
    self.state.reset();

    let delta = match self
      .prepare_watch(req.files, req.directories, req.missing, req.start_time)
      .await
    {
      Ok(delta) => delta,
      Err(e) => {
        req.event_aggregate_handler.on_error(e);
        return;
      }
    };

    self
      .executor
      .wait_for_execute(req.event_aggregate_handler, req.event_handler)
      .await;

    self.dispatch_delta_followups(delta).await;
    let _ = req.done.send(());
  }

  async fn dispatch_delta_followups(&mut self, mut delta: subscriptions::SubscriptionDelta) {
    // A successful disk sync covers all subscriptions, including earlier failed refreshes.
    for (_, pending) in self.pending_file_links.drain() {
      delta.dangling_links.extend(pending.dangling_links);
      delta
        .dirs_to_scan
        .extend(pending.dirs_to_scan.into_iter().filter(|dir| {
          self
            .state
            .manager
            .get(dir)
            .is_some_and(|dw| dw.scan().needs_initial_scan())
        }));
    }
    for event in delta.attach_events {
      let _ = self.event_tx.send(EventWork::Attached(event));
    }

    if !delta.dirs_to_scan.is_empty() {
      let manager = &self.state.manager;
      let watch_hook = (USE_DIRECTORY_WATCHES || manager.follow_symlinks)
        .then_some(self.event_source.as_ref() as &dyn scan::DirWatchHook);
      let scanned = scan::scan_directory_tree(manager, delta.dirs_to_scan, true, watch_hook).await;
      let mut dangling_links = TargetPathMap::<Vec<LogicalPath>>::default();
      for (target, link) in delta.dangling_links {
        dangling_links.entry(target).or_default().push(link);
      }
      for ev in scanned {
        let links = if ev.kind == FsEventKind::Remove {
          dangling_links.remove(&ev.path).unwrap_or_default()
        } else {
          Vec::new()
        };
        let _ = self.event_tx.send(EventWork::Process {
          event: ev,
          origin: EventOrigin::Scan,
          retargeted_links: links.into_boxed_slice(),
        });
      }
    }

    if !delta.deferred_prune.is_empty() {
      self.state.manager.prune_deferred(delta.deferred_prune);
    }
  }

  async fn prepare_watch(
    &mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> rspack_error::Result<subscriptions::SubscriptionDelta> {
    let delta = self
      .state
      .update_with_start_time(files, directories, missing, start_time)
      .await?;

    self.sync_event_source()?;
    Ok(delta)
  }

  fn sync_event_source(&self) -> rspack_error::Result<()> {
    let explicit_patterns = self.analyzer.analyze(self.state.view());
    let watch_result = {
      let mut event_source = self.event_source.lock().expect("lock event source");
      let nested_dirs = if USE_DIRECTORY_WATCHES {
        self.state.manager.active_nested_directories()
      } else {
        Vec::new()
      };
      let mut watch_patterns = merge_watch_patterns(explicit_patterns, nested_dirs);
      let external = if self.state.manager.follow_symlinks {
        self.state.manager.links.watch_dirs()
      } else {
        Default::default()
      };
      event_source.sync_patterns(&mut watch_patterns, &external)
    };
    if let Err(error) = watch_result {
      self.analyzer.invalidate_all();
      return Err(error);
    }

    Ok(())
  }
}
