use std::sync::Arc;

use rspack_paths::InternedPath;

use crate::{
  FsEventKind,
  event_source::FakeEventSource,
  graph::{DirEvent, LogicalKind, ResolvedTargets, WatcherEngine, messages::WeakEngineTx},
  ignored::IgnoredMatcher,
  paths::{LogicalPath, LogicalPathMap},
};

/// Verifies that `FileHop` and `DirHop` subscriptions inherit logical `missing`
/// suppression for initial-missing removals (both `attach_notices` and
/// `EntryInitialMissing`) while still reporting live `EntryRemoved`.
pub fn verify_missing_hop_suppresses_initial_removal(root: &InternedPath) {
  let root_buf = root.as_path();
  let (engine_tx, _engine_rx) = tokio::sync::mpsc::unbounded_channel();
  let (resolved_tx, _resolved_rx) = tokio::sync::mpsc::unbounded_channel();
  let mut engine = WatcherEngine::new(
    Arc::new(IgnoredMatcher::new(crate::FsWatcherIgnored::None)),
    true,
    Box::new(FakeEventSource::default()),
    WeakEngineTx::new(&engine_tx),
    resolved_tx,
  );
  engine.scan_scheduler.set_auto_pump(false);

  // Mark `root` as already scanned so attaching missing hops produces attach Unlink notices.
  let (root_id, _) = engine.get_or_create_dir(root, Some((true, false)));
  let finished_at = engine.dirs[root_id].scan.mark_initial_finished();
  let start_ms = finished_at.saturating_sub(1);
  let mut reusable = LogicalPathMap::default();

  // 1. Missing logical entry with a missing FileHop: suppress attach Unlink & EntryInitialMissing,
  //    but still report live EntryRemoved.
  let missing_logical = LogicalPath::new(InternedPath::from(root_buf.join("missing-link")));
  let missing_target = InternedPath::from(root_buf.join("missing-target"));
  let missing_hop = InternedPath::from(root_buf.join("gone-hop"));
  engine.attach_resolved_item(
    LogicalKind::Missing,
    missing_logical.clone(),
    ResolvedTargets {
      target: Some(missing_target),
      hops: vec![missing_hop.clone()],
    },
    start_ms,
    false,
    &mut reusable,
  );
  assert!(
    engine.drain_dispatch().is_none(),
    "Missing FileHop must suppress attach-time Unlink"
  );
  engine
    .dispatch_queue
    .push_back(DirEvent::EntryInitialMissing {
      dir: root_id,
      entry: missing_hop.clone(),
    });
  assert!(
    engine.drain_dispatch().is_none(),
    "Missing FileHop must suppress EntryInitialMissing"
  );
  engine.dispatch_queue.push_back(DirEvent::EntryRemoved {
    dir: root_id,
    entry: missing_hop,
  });
  let live_removed = engine
    .drain_dispatch()
    .expect("live EntryRemoved on Missing FileHop must still emit Remove");
  assert!(
    live_removed
      .dependencies
      .iter()
      .any(|ev| ev.path == *missing_logical.as_interned() && ev.kind == FsEventKind::Remove),
    "expected Remove for live hop removal, got {:?}",
    live_removed.dependencies
  );

  // 2. File logical entry with FileHop: trailing-slash Missing does not mask it on Unix,
  //    while exact Missing (in-place upgrade to FileAndMissing) immediately masks the same hop.
  let file_logical = LogicalPath::new(InternedPath::from(root_buf.join("file-link")));
  #[cfg(unix)]
  {
    let file_slash_missing =
      LogicalPath::new(InternedPath::from(format!("{}/", file_logical.as_str())));
    engine.attach_resolved_item(
      LogicalKind::Missing,
      file_slash_missing,
      ResolvedTargets {
        target: Some(InternedPath::from(format!("{}/", file_logical.as_str()))),
        hops: Vec::new(),
      },
      start_ms,
      false,
      &mut reusable,
    );
    let _ = engine.drain_dispatch();
  }
  let file_target = InternedPath::from(root_buf.join("file-target"));
  let file_hop = InternedPath::from(root_buf.join("file-gone-hop"));
  engine.attach_resolved_item(
    LogicalKind::File,
    file_logical.clone(),
    ResolvedTargets {
      target: Some(file_target),
      hops: vec![file_hop.clone()],
    },
    start_ms,
    false,
    &mut reusable,
  );
  let file_attach = engine
    .drain_dispatch()
    .expect("File FileHop without exact Missing must emit attach Remove");
  assert!(
    file_attach
      .dependencies
      .iter()
      .any(|ev| ev.path == *file_logical.as_interned() && ev.kind == FsEventKind::Remove),
    "expected Remove for unmasked File FileHop, got {:?}",
    file_attach.dependencies
  );

  // Upgrade file_logical in place to FileAndMissing: the existing FileHop is now masked.
  engine.attach_resolved_item(
    LogicalKind::Missing,
    file_logical.clone(),
    ResolvedTargets {
      target: Some(file_logical.as_interned().clone()),
      hops: Vec::new(),
    },
    start_ms,
    false,
    &mut reusable,
  );
  let _ = engine.drain_dispatch();
  engine
    .dispatch_queue
    .push_back(DirEvent::EntryInitialMissing {
      dir: root_id,
      entry: file_hop,
    });
  assert!(
    engine.drain_dispatch().is_none(),
    "FileAndMissing FileHop must suppress EntryInitialMissing"
  );

  // 3. Directory with trailing slash and DirHop: masked by normalized logical Missing.
  let dir_base = InternedPath::from(root_buf.join("dir-link"));
  let dir_slash = LogicalPath::new(InternedPath::from(format!("{}/", dir_base.as_str())));
  let dir_hop = InternedPath::from(root_buf.join("dir-gone-hop"));
  engine.attach_resolved_item(
    LogicalKind::Missing,
    LogicalPath::new(dir_base.clone()),
    ResolvedTargets {
      target: Some(dir_base.clone()),
      hops: Vec::new(),
    },
    start_ms,
    false,
    &mut reusable,
  );
  let _ = engine.drain_dispatch();
  engine.attach_resolved_item(
    LogicalKind::Directory,
    dir_slash,
    ResolvedTargets {
      target: Some(dir_base),
      hops: vec![dir_hop.clone()],
    },
    start_ms,
    false,
    &mut reusable,
  );
  assert!(
    engine.drain_dispatch().is_none(),
    "DirHop masked by normalized Missing must suppress attach-time Unlink"
  );
  engine
    .dispatch_queue
    .push_back(DirEvent::EntryInitialMissing {
      dir: root_id,
      entry: dir_hop,
    });
  assert!(
    engine.drain_dispatch().is_none(),
    "DirHop masked by normalized Missing must suppress EntryInitialMissing"
  );
}
