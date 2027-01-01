use std::{
  collections::VecDeque,
  sync::{Arc, Mutex},
  time::SystemTime,
};

use futures::stream::{FuturesUnordered, StreamExt};
use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::time::system_time_to_millis;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{DirectoryScanState, ScanDelta, WatchOrderRecorder};
use crate::{
  FsEventKind, ResolvedEvents, TimeInfoEntries,
  event_source::FakeEventSource,
  graph::{
    DirEvent, LogicalKind, SubConsumer, WatcherEngine,
    actor::handle_scan_completed,
    messages::{EngineMsg, WeakEngineTx},
    time_info::collect_time_info_draft,
    watch_batch,
  },
  ignored::IgnoredMatcher,
  paths::{normalize_dir_path, owner_path},
  scan::{
    ScanMode,
    pipeline::{ScanRequest, run_directory_scan},
  },
};

struct ScanHarnessInner {
  engine: WatcherEngine,
  _engine_tx: UnboundedSender<EngineMsg>,
  engine_rx: UnboundedReceiver<EngineMsg>,
  resolved_rx: UnboundedReceiver<ResolvedEvents>,
  pending_scans: VecDeque<ScanRequest>,
}

impl ScanHarnessInner {
  fn drain_async_msgs(&mut self) {
    while let Ok(msg) = self.engine_rx.try_recv() {
      let mut on_err = |_| {};
      crate::graph::actor::handle_runtime_msg(msg, &mut self.engine, &mut on_err);
    }
  }

  fn absorb_scheduler_queue(&mut self) -> Vec<InternedPath> {
    let queued = self.engine.scan_scheduler.take_queued();
    let paths: Vec<InternedPath> = queued.iter().map(|r| r.dir_path.clone()).collect();
    self.pending_scans.extend(queued);
    paths
  }

  fn drain_resolved(&mut self, out: &mut Vec<(InternedPath, FsEventKind)>) {
    while let Ok(batch) = self.resolved_rx.try_recv() {
      for ev in batch.raw {
        if let Some(kind) = ev.kind.as_fs_event_kind() {
          let kind = match kind {
            FsEventKind::Create => FsEventKind::Change,
            other => other,
          };
          out.push((ev.path, kind));
        }
      }
      for ev in batch.recovered {
        let kind = match ev.kind {
          FsEventKind::Create => FsEventKind::Change,
          other => other,
        };
        out.push((ev.path, kind));
      }
    }
  }
}

pub struct ScanHarness {
  inner: Arc<Mutex<ScanHarnessInner>>,
}

impl ScanHarness {
  pub fn new(ignored: crate::FsWatcherIgnored, follow_symlinks: bool) -> Self {
    let matcher = Arc::new(IgnoredMatcher::new(ignored));
    let (engine_tx, engine_rx) = unbounded_channel();
    let (resolved_tx, resolved_rx) = unbounded_channel();
    let mut engine = WatcherEngine::new(
      matcher,
      follow_symlinks,
      Box::new(FakeEventSource::default()),
      WeakEngineTx::new(&engine_tx),
      resolved_tx,
    );
    engine.scan_scheduler.set_auto_pump(false);
    Self {
      inner: Arc::new(Mutex::new(ScanHarnessInner {
        engine,
        _engine_tx: engine_tx,
        engine_rx,
        resolved_rx,
        pending_scans: VecDeque::new(),
      })),
    }
  }

  pub async fn update(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> rspack_error::Result<ScanDelta> {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir = None;
    let add_files: Vec<_> = files
      .0
      .iter()
      .map(|p| watch_batch::absolutize(&mut base_dir, p.clone()))
      .collect();
    let add_dirs: Vec<_> = directories
      .0
      .iter()
      .map(|p| watch_batch::absolutize(&mut base_dir, p.clone()))
      .collect();
    let add_missing: Vec<_> = missing
      .0
      .iter()
      .map(|p| watch_batch::absolutize(&mut base_dir, p.clone()))
      .collect();

    let (ignored, follow_symlinks) = {
      let guard = self.inner.lock().expect("scan harness poisoned");
      (
        Arc::clone(&guard.engine.ignored),
        guard.engine.follow_symlinks,
      )
    };

    let demote_add_dirs = if ignored.is_async() {
      add_dirs.clone()
    } else {
      Vec::new()
    };

    let mut resolved_items =
      Vec::with_capacity(add_files.len() + add_dirs.len() + add_missing.len());
    for (kind, list) in [
      (LogicalKind::File, add_files),
      (LogicalKind::Directory, add_dirs),
      (LogicalKind::Missing, add_missing),
    ] {
      for logical in list {
        if let Some(resolved) =
          watch_batch::resolve_item_targets(kind, &logical, follow_symlinks, &ignored).await
        {
          resolved_items.push((kind, logical, resolved));
        }
      }
    }

    let (deferred_close, demote_candidates, added_files, added_directories, added_missing) = {
      let mut guard = self.inner.lock().expect("scan harness poisoned");
      guard.drain_async_msgs();

      let mut deferred_close = Vec::new();
      let mut base_dir_rem = None;
      {
        let engine = &mut guard.engine;
        engine.take_removed_logical(
          LogicalKind::File,
          &files.1,
          &mut base_dir_rem,
          &mut deferred_close,
        );
        engine.take_removed_logical(
          LogicalKind::Missing,
          &missing.1,
          &mut base_dir_rem,
          &mut deferred_close,
        );
        engine.take_removed_logical(
          LogicalKind::Directory,
          &directories.1,
          &mut base_dir_rem,
          &mut deferred_close,
        );
      }

      let mut added_files = Vec::new();
      let mut added_directories = Vec::new();
      let mut added_missing = Vec::new();
      for (kind, logical, resolved) in resolved_items {
        let raw_path = logical.as_interned().clone();
        match kind {
          LogicalKind::File => added_files.push(raw_path),
          LogicalKind::Directory => added_directories.push(raw_path),
          LogicalKind::Missing => {
            added_missing.push(raw_path);
          }
        }
        guard
          .engine
          .attach_resolved_item(kind, logical, resolved, start_ms, false);
      }
      let demote_candidates = if ignored.is_async() {
        guard
          .engine
          .collect_demote_ignore_candidates(&deferred_close, &demote_add_dirs)
      } else {
        Vec::new()
      };
      (
        deferred_close,
        demote_candidates,
        added_files,
        added_directories,
        added_missing,
      )
    };

    let mut ignored_demote_paths = InternedPathSet::default();
    for path in demote_candidates {
      if ignored.is_ignored(path.as_str()).await {
        ignored_demote_paths.insert(path);
      }
    }

    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.engine.suppress_masked_attach_removals();
    guard
      .engine
      .finish_watch_removals(deferred_close, &ignored_demote_paths);
    let _ = guard.engine.event_source.flush_plan();

    let dirs_to_scan = guard.absorb_scheduler_queue();
    let events = guard.engine.drain_dispatch();
    guard.engine.emit_resolved_if_any(events);
    let mut attach_events = Vec::new();
    guard.drain_resolved(&mut attach_events);

    Ok(ScanDelta {
      added_files,
      added_directories,
      added_missing,
      dirs_to_scan,
      attach_events,
    })
  }

  pub async fn scan_directory(
    &self,
    dir: &InternedPath,
    initial: bool,
  ) -> (Vec<(InternedPath, FsEventKind)>, Vec<InternedPath>) {
    let norm = normalize_dir_path(dir);
    let mode = ScanMode::from_initial(initial);
    let (mut req, ignored, follow_symlinks, cancel) = {
      let mut guard = self.inner.lock().expect("scan harness poisoned");
      guard.drain_async_msgs();
      let Some(&dir_id) = guard.engine.dir_by_path.get(&norm) else {
        return (Vec::new(), Vec::new());
      };
      let req = if let Some(pos) = guard
        .pending_scans
        .iter()
        .position(|item| item.dir_id == dir_id)
      {
        let mut req = guard
          .pending_scans
          .remove(pos)
          .expect("validated queue index");
        let dw = &mut guard.engine.dirs[dir_id];
        dw.scan.cancel();
        req.scan_id = dw.scan.begin();
        req.mode = mode;
        req.nested_watching = dw.nested_watching;
        req.watched_entries = dw.watched_entry_paths();
        req.real_chain = dw.real_chain.clone();
        req
      } else {
        let dw = &mut guard.engine.dirs[dir_id];
        if dw.scan.is_scanning() {
          dw.scan.request_again(mode);
          return (Vec::new(), Vec::new());
        }
        let scan_id = dw.scan.begin();
        ScanRequest {
          dir_id,
          dir_path: dw.path.clone(),
          scan_id,
          mode,
          nested_watching: dw.nested_watching,
          watched_entries: dw.watched_entry_paths(),
          real_chain: dw.real_chain.clone(),
        }
      };
      (
        req,
        Arc::clone(&guard.engine.ignored),
        guard.engine.follow_symlinks,
        guard.engine.scan_scheduler.cancel_signal(),
      )
    };

    let mut all_events = Vec::new();
    let mut child_dirs = Vec::new();
    loop {
      let dir_id = req.dir_id;
      let completed = run_directory_scan(
        req,
        Arc::clone(&ignored),
        follow_symlinks,
        false,
        cancel.clone(),
      )
      .await;
      let mut guard = self.inner.lock().expect("scan harness poisoned");
      guard.drain_async_msgs();
      let mut on_err = |_| {};
      handle_scan_completed(completed, &mut guard.engine, &mut on_err);
      let next_children = guard.absorb_scheduler_queue();
      guard.drain_resolved(&mut all_events);
      if let Some(restart_pos) = guard
        .pending_scans
        .iter()
        .position(|item| item.dir_id == dir_id)
      {
        req = guard
          .pending_scans
          .remove(restart_pos)
          .expect("validated restart index");
        for c in next_children {
          if guard.engine.dir_by_path.get(&c).copied() != Some(dir_id) {
            child_dirs.push(c);
          }
        }
      } else {
        child_dirs.extend(next_children);
        break;
      }
    }
    (all_events, child_dirs)
  }

  pub async fn scan_directory_tree(
    &self,
    roots: Vec<InternedPath>,
    initial: bool,
    watch_recorder: Option<&WatchOrderRecorder>,
  ) -> Vec<(InternedPath, FsEventKind)> {
    let mut work_queue: VecDeque<ScanRequest> = VecDeque::new();
    let (ignored, follow_symlinks, cancel) = {
      let mut guard = self.inner.lock().expect("scan harness poisoned");
      guard.drain_async_msgs();
      if let Some(recorder) = watch_recorder {
        let log = recorder.log_handle();
        let watched_now = guard.engine.event_source.watched_paths();
        {
          let mut locked = log.lock().expect("watch recorder poisoned");
          locked.extend(watched_now);
          for root in &roots {
            let norm = normalize_dir_path(root);
            if guard
              .engine
              .dir_by_path
              .get(&norm)
              .is_some_and(|&id| !guard.engine.dirs[id].exists)
              && !locked.contains(&norm)
            {
              locked.push(norm);
            }
          }
        }
        guard.engine.event_source.set_acquire_log(Some(log));
      }
      for root in roots {
        let norm = normalize_dir_path(&root);
        let Some(&dir_id) = guard.engine.dir_by_path.get(&norm) else {
          continue;
        };
        if let Some(pos) = guard
          .pending_scans
          .iter()
          .position(|item| item.dir_id == dir_id)
        {
          let mut req = guard
            .pending_scans
            .remove(pos)
            .expect("validated queue index");
          req.mode = ScanMode::from_initial(initial);
          work_queue.push_back(req);
        } else {
          let dw = &mut guard.engine.dirs[dir_id];
          let scan_id = dw.scan.begin();
          work_queue.push_back(ScanRequest {
            dir_id,
            dir_path: dw.path.clone(),
            scan_id,
            mode: ScanMode::from_initial(initial),
            nested_watching: dw.nested_watching,
            watched_entries: dw.watched_entry_paths(),
            real_chain: dw.real_chain.clone(),
          });
        }
      }
      (
        Arc::clone(&guard.engine.ignored),
        guard.engine.follow_symlinks,
        guard.engine.scan_scheduler.cancel_signal(),
      )
    };

    let mut events = Vec::new();
    let mut in_flight = FuturesUnordered::new();
    let mut handles: Vec<tokio::task::AbortHandle> = Vec::new();

    loop {
      if cancel.is_cancelled() {
        for handle in handles {
          handle.abort();
        }
        break;
      }
      while in_flight.len() < 8
        && let Some(req) = work_queue.pop_front()
      {
        let ignored = Arc::clone(&ignored);
        let cancel = cancel.clone();
        let handle = tokio::spawn(async move {
          run_directory_scan(req, ignored, follow_symlinks, false, cancel).await
        });
        handles.push(handle.abort_handle());
        in_flight.push(handle);
      }
      let next = tokio::select! {
        _ = cancel.cancelled() => {
          for handle in handles {
            handle.abort();
          }
          break;
        }
        next = in_flight.next() => next,
      };
      let Some(joined) = next else {
        break;
      };
      if let Ok(completed) = joined {
        let mut guard = self.inner.lock().expect("scan harness poisoned");
        guard.drain_async_msgs();
        let mut on_err = |_| {};
        handle_scan_completed(completed, &mut guard.engine, &mut on_err);
        let queued = guard.engine.scan_scheduler.take_queued();
        work_queue.extend(queued);
        guard.drain_resolved(&mut events);
      }
    }

    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.drain_async_msgs();
    if watch_recorder.is_some() {
      guard.engine.event_source.set_acquire_log(None);
    }
    guard.drain_resolved(&mut events);
    events
  }

  pub fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.drain_async_msgs();
    collect_time_info_draft(&guard.engine).finalize()
  }

  pub fn watcher_counts(&self) -> (usize, (usize, usize)) {
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.drain_async_msgs();
    let engine = &guard.engine;
    let files_sum = engine.dirs.values().map(|dw| dw.files.len()).sum();
    let logical_len =
      engine.logical_files.len() + engine.logical_dirs.len() + engine.logical_missing.len();
    (engine.dirs.len(), (files_sum, logical_len))
  }

  pub fn is_absent_dir(&self, dir: &InternedPath) -> bool {
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.drain_async_msgs();
    let norm = normalize_dir_path(dir);
    guard
      .engine
      .dir_by_path
      .get(&norm)
      .copied()
      .is_some_and(|id| {
        !guard.engine.unreadable_dirs.contains(&id)
          && guard.engine.dirs.get(id).is_some_and(|dw| !dw.exists)
      })
  }

  pub fn close(&self) {
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.engine.closed = true;
    guard.pending_scans.clear();
    guard.engine.scan_scheduler.clear();
    for (_, dw) in &mut guard.engine.dirs {
      dw.scan.cancel();
    }
  }

  pub fn reset(&self) {}

  /// Replays an attach queued when the child was observed as a plain directory.
  pub fn replay_plain_child_attach(&self, child: &InternedPath) {
    let entry_path = normalize_dir_path(child);
    let parent_path = owner_path(&entry_path).expect("child must have a parent");
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    let parent = guard.engine.dir_by_path[&parent_path];
    guard
      .engine
      .apply_effects(vec![crate::graph::DirEffect::AttachNestedChild {
        parent,
        entry_path,
        real_path: None,
        appeared: false,
      }]);
    guard.absorb_scheduler_queue();
  }

  pub fn record_discovered_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    let norm = normalize_dir_path(dir);
    let Some(parent) = owner_path(&norm) else {
      return false;
    };
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    let Some(&parent_id) = guard.engine.dir_by_path.get(&parent) else {
      return false;
    };
    let mut events: Vec<DirEvent> = Vec::new();
    let mut effects = Vec::new();
    let recorded = if let Some(parent_dw) = guard.engine.dirs.get_mut(parent_id) {
      if !initial {
        parent_dw.scan.record_live_update(&norm);
      }
      parent_dw
        .sync_subdirectory(
          &norm,
          birthtime,
          mtime,
          None,
          initial,
          &mut events,
          &mut effects,
        )
        .has_transition()
    } else {
      false
    };
    guard.engine.dispatch_queue.extend(events);
    guard.engine.apply_effects(effects);
    guard.absorb_scheduler_queue();
    recorded
  }

  pub fn directory_state(&self, dir: &InternedPath) -> Option<DirectoryScanState> {
    let mut guard = self.inner.lock().expect("scan harness poisoned");
    guard.drain_async_msgs();
    let norm = normalize_dir_path(dir);
    let dir_id = *guard.engine.dir_by_path.get(&norm)?;
    let dw = guard.engine.dirs.get(dir_id)?;
    let has_explicit_directory_sub = dw.self_subs.iter().any(|sub_id| {
      guard
        .engine
        .subs
        .get(*sub_id)
        .is_some_and(|s| s.is_active() && matches!(s.consumer, SubConsumer::ExternalDir { .. }))
    });
    let parent_context = dw.self_subs.iter().find_map(|sub_id| {
      let sub = guard.engine.subs.get(*sub_id)?;
      if !sub.is_active() {
        return None;
      }
      match &sub.consumer {
        SubConsumer::NestedChild { parent_dir, .. } => {
          guard.engine.dirs.get(*parent_dir).map(|p| p.path.clone())
        }
        _ => None,
      }
    });
    Some(DirectoryScanState {
      nested_watching: dw.nested_watching,
      has_explicit_directory_sub,
      parent_context,
      scanning: dw.scan.is_scanning(),
      scan_again: dw.scan.has_scan_again(),
      initial_scan: dw.scan.is_initial(),
      scan_id: dw.scan.scan_id(),
      directories: dw.directories.keys().cloned().collect(),
      files: dw
        .files
        .iter()
        .filter(|(_, rec)| rec.time.is_some())
        .map(|(path, _)| path.clone())
        .collect(),
    })
  }
}
