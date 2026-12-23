//! Internal test support for the graph watcher engine.

mod analyzer;
mod analyzer_helpers;
mod hop_checks;
mod scan_harness;

use std::{
  sync::{Arc, Mutex},
  time::Instant,
};

pub use analyzer::DirectoryAnalyzer;
pub use hop_checks::verify_missing_hop_suppresses_initial_removal;
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
pub use scan_harness::ScanHarness;

use crate::{FsEventKind, FsWatcher};
pub use crate::{link_resolver::LinkResolver, paths::normalize_dir_path};

pub const TEST_FS_ACCURACY_MS: u64 = 10;

/// Pin the process-wide filesystem accuracy so parallel non-accuracy tests
/// observe a deterministic accuracy floor instead of racing while narrowing.
pub fn pin_fs_accuracy_for_test(accuracy: u64) {
  crate::time::set_fs_accuracy_for_test(accuracy);
}

/// Pin process-wide filesystem accuracy to [`TEST_FS_ACCURACY_MS`] (`10ms`)
/// in non-accuracy test binaries.
pub fn setup_test_fs_accuracy() {
  pin_fs_accuracy_for_test(TEST_FS_ACCURACY_MS);
}

/// Recorded under the aggregate-set lock to preserve acceptance and snapshot order.
#[derive(Debug)]
pub enum ExecutorEvent {
  Accepted {
    at: Instant,
    events: Vec<(String, FsEventKind)>,
  },
  Aggregated {
    at: Instant,
    changed_files: FxHashSet<String>,
    deleted_files: FxHashSet<String>,
  },
}

pub(crate) type ExecutorTrace = Arc<Mutex<Vec<ExecutorEvent>>>;

/// Read after closing the watcher to inspect its complete executor timeline.
pub fn take_executor_events(watcher: &FsWatcher) -> Vec<ExecutorEvent> {
  std::mem::take(
    &mut *watcher
      .executor_trace
      .lock()
      .expect("executor trace poisoned"),
  )
}

/// Capture the explicit dependencies now and finish collecting their context members later.
pub fn begin_time_info_snapshot(
  watcher: &FsWatcher,
) -> impl FnOnce() -> (crate::TimeInfoEntries, crate::TimeInfoEntries) + '_ {
  let (reply_tx, reply_rx) = crate::graph::messages::sync_reply();
  let draft = if watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::CollectTimeInfo { reply: reply_tx })
    .is_ok()
  {
    reply_rx.recv()
  } else {
    None
  };
  move || match draft {
    Some(draft) => draft.finalize(),
    None => (Vec::new(), Vec::new()),
  }
}

pub struct AnalyzedEvents {
  pub dependencies: Vec<(InternedPath, FsEventKind)>,
  pub raw: Vec<(InternedPath, FsEventKind)>,
  pub context_removal: Option<InternedPath>,
}

pub struct ScanDelta {
  pub added_files: Vec<InternedPath>,
  pub added_directories: Vec<InternedPath>,
  pub added_missing: Vec<InternedPath>,
  pub dirs_to_scan: Vec<InternedPath>,
  pub attach_events: Vec<(InternedPath, FsEventKind)>,
}

pub struct DirectoryScanState {
  pub nested_watching: bool,
  pub has_explicit_directory_sub: bool,
  pub parent_context: Option<InternedPath>,
  pub scanning: bool,
  pub scan_again: bool,
  pub initial_scan: bool,
  pub scan_id: u64,
  pub directories: Vec<InternedPath>,
  pub files: Vec<InternedPath>,
}

#[derive(Clone, Default)]
pub struct WatchOrderRecorder {
  watched: Arc<Mutex<Vec<InternedPath>>>,
}

impl WatchOrderRecorder {
  pub fn watched_dirs(&self) -> Vec<InternedPath> {
    self
      .watched
      .lock()
      .expect("watch recorder poisoned")
      .clone()
  }

  pub(crate) fn log_handle(&self) -> Arc<Mutex<Vec<InternedPath>>> {
    Arc::clone(&self.watched)
  }
}

fn inspect_engine<R: Send + 'static>(
  watcher: &FsWatcher,
  f: impl FnOnce(&crate::graph::WatcherEngine) -> R + Send + 'static,
) -> Option<R> {
  let (tx, rx) = crate::graph::messages::sync_reply();
  watcher
    .engine_tx
    .send(crate::graph::messages::EngineMsg::Inspect(Box::new(
      move |engine| {
        tx.send(f(engine));
      },
    )))
    .ok()?;
  rx.recv()
}

pub fn watcher_counts(watcher: &FsWatcher) -> (usize, (usize, usize)) {
  inspect_engine(watcher, |engine| {
    let dir_count = engine.dirs.len();
    let files_sum = engine.dirs.values().map(|dw| dw.files.len()).sum();
    (dir_count, (files_sum, engine.logical_len()))
  })
  .unwrap_or((0, (0, 0)))
}

/// Inspect active external entry subscriptions for an exact entry path as `(sub_id_ffi, kind_tag)` pairs.
pub fn entry_sub_snapshot(watcher: &FsWatcher, entry: &InternedPath) -> Vec<(u64, &'static str)> {
  use slotmap::Key;

  let Some(owner) = crate::paths::owner_path(entry) else {
    return Vec::new();
  };
  let entry = entry.clone();
  inspect_engine(watcher, move |engine| {
    let Some(&dir_id) = engine.dir_by_path.get(&owner) else {
      return Vec::new();
    };
    let Some(dw) = engine.dirs.get(dir_id) else {
      return Vec::new();
    };
    let Some(sub_ids) = dw.entry_subs.get(&entry) else {
      return Vec::new();
    };
    sub_ids
      .iter()
      .filter_map(|&id| {
        let sub = engine.subs.get(id)?;
        if !sub.is_active() {
          return None;
        }
        let tag = match sub.consumer {
          crate::graph::SubConsumer::ExternalEntry { kind, .. } => match kind {
            crate::graph::ExternalEntryKind::File => "File",
            crate::graph::ExternalEntryKind::Missing => "Missing",
            crate::graph::ExternalEntryKind::FileAndMissing => "FileAndMissing",
            crate::graph::ExternalEntryKind::FileHop => "FileHop",
            crate::graph::ExternalEntryKind::DirHop => "DirHop",
          },
          _ => return None,
        };
        Some((id.data().as_ffi(), tag))
      })
      .collect()
  })
  .unwrap_or_default()
}

pub fn context_index_len(watcher: &FsWatcher) -> usize {
  inspect_engine(watcher, |engine| {
    engine
      .dirs
      .values()
      .map(|dw| dw.files.len() + dw.directories.len())
      .sum()
  })
  .unwrap_or(0)
}

pub fn directory_watcher_has_no_files(watcher: &FsWatcher, dir: &InternedPath) -> bool {
  let norm = normalize_dir_path(dir);
  inspect_engine(watcher, move |engine| {
    engine
      .dir_by_path
      .get(&norm)
      .and_then(|id| engine.dirs.get(*id))
      .is_some_and(|dw| dw.files.is_empty())
  })
  .unwrap_or(false)
}

pub fn verify_dir_node_removed_times_cap() {
  use std::time::{Duration, SystemTime};
  let now = SystemTime::now();
  let earlier = now - Duration::from_secs(3600);
  let now_ms = rspack_util::time::current_time();
  let mut dirs: slotmap::SlotMap<crate::graph::DirId, crate::graph::DirNode> =
    slotmap::SlotMap::with_key();
  let id = dirs.insert_with_key(|id| crate::graph::DirNode::new(id, "/r".into(), true, false));
  let dw = &mut dirs[id];
  let (child_file, subdir_slash, subdir_norm) = (
    InternedPath::from("/r/c"),
    InternedPath::from("/r/d/"),
    InternedPath::from("/r/d"),
  );
  let mut events = Vec::new();
  let mut effects = Vec::new();
  let update = |initial, ignore_when_equal| crate::graph::dir_snapshot::FileTimeUpdate {
    initial,
    ignore_when_equal,
    check_aged_same_mtime: false,
    appeared: false,
    is_symlink: false,
    now: now_ms,
  };
  assert!(dw.set_file_time(
    &child_file,
    earlier,
    update(true, false),
    &mut events,
    &mut effects
  ));
  assert!(!dw.set_file_time(
    &child_file,
    earlier,
    update(false, true),
    &mut events,
    &mut effects
  ));
  assert!(dw.set_directory(
    &subdir_slash,
    earlier,
    Some(earlier),
    None,
    true,
    &mut events,
    &mut effects
  ));
  assert!(!dw.set_directory(
    &InternedPath::from("/r"),
    earlier,
    None,
    None,
    true,
    &mut events,
    &mut effects
  ));
  assert!(dw.set_missing(&child_file, false, &mut events, &mut effects));
  assert!(dw.removed_times.contains_key(&child_file));
  assert!(dw.set_file_time(
    &child_file,
    now,
    update(false, false),
    &mut events,
    &mut effects
  ));
  assert!(!dw.removed_times.contains_key(&child_file));
  assert!(dw.directory_safe_times.contains_key(&subdir_norm));
  dw.on_directory_removed(true, &mut events, &mut effects);
  assert!(!dw.exists);

  dw.removed_times.clear();
  dw.removed_times.insert(InternedPath::from("/r/old"), 0);
  for index in 0..1025 {
    let path = InternedPath::from(format!("/r/f{index}"));
    assert!(dw.set_file_time(&path, now, update(false, false), &mut events, &mut effects));
    assert!(dw.set_missing(&path, false, &mut events, &mut effects));
    if index == 1023 {
      assert_eq!(dw.removed_times.len(), 1024);
    }
  }
  assert_eq!(dw.removed_times.len(), 1);
  assert!(!dw.removed_times.contains_key(&InternedPath::from("/r/old")));
}

pub fn verify_parent_watch_failure_does_not_bump_refcount() {
  use rspack_paths::InternedPathMap;

  use crate::event_source::native::install_parent_watches;

  let parent = InternedPath::from("/r");
  let mut refcounts = InternedPathMap::default();
  let mut calls = 0usize;

  let installed_fail = install_parent_watches(
    &mut refcounts,
    std::slice::from_ref(&parent),
    |_| -> Result<(), ()> {
      calls += 1;
      Err(())
    },
  );
  assert_eq!(calls, 1);
  assert!(installed_fail.is_empty());
  assert!(!refcounts.contains_key(&parent));

  let installed_retry = install_parent_watches(
    &mut refcounts,
    std::slice::from_ref(&parent),
    |_| -> Result<(), ()> {
      calls += 1;
      Ok(())
    },
  );
  assert_eq!(calls, 2);
  assert_eq!(installed_retry.as_slice(), std::slice::from_ref(&parent));
  assert_eq!(refcounts.get(&parent), Some(&1));

  let installed_reuse = install_parent_watches(
    &mut refcounts,
    std::slice::from_ref(&parent),
    |_| -> Result<(), ()> {
      calls += 1;
      panic!("watch_dir must not be called when refcount > 0");
    },
  );
  assert_eq!(calls, 2);
  assert_eq!(installed_reuse.as_slice(), std::slice::from_ref(&parent));
  assert_eq!(refcounts.get(&parent), Some(&2));

  // Releasing the failed entry decrements nothing because it holds no installed parent watch.
  for path in &installed_fail {
    if let Some(count) = refcounts.get_mut(path) {
      *count = count.saturating_sub(1);
    }
  }
  assert_eq!(refcounts.get(&parent), Some(&2));
}

pub fn verify_windows_watch_plan_installs_before_unwatch() {
  use notify::RecursiveMode;
  use rspack_paths::InternedPathMap;
  use slotmap::SlotMap;

  use crate::{
    event_source::native::{NativeWatchEntry, WindowsWatchOps, apply_windows_watch_plan},
    graph::{DirId, OsWatchId},
  };

  #[derive(Debug, PartialEq, Eq)]
  enum Op {
    Watch(InternedPath, RecursiveMode),
    Unwatch(InternedPath),
  }

  #[derive(Default)]
  struct FakeOps {
    ops: Vec<Op>,
    fail_path: Option<InternedPath>,
  }

  impl WindowsWatchOps for FakeOps {
    type Error = ();
    fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), ()> {
      self.ops.push(Op::Watch(path.clone(), mode));
      if self.fail_path.as_ref() == Some(path) {
        Err(())
      } else {
        Ok(())
      }
    }
    fn unwatch(&mut self, path: &InternedPath) {
      self.ops.push(Op::Unwatch(path.clone()));
    }
    fn is_dir_gone(&self, _: &NativeWatchEntry, _: &()) -> bool {
      false
    }
  }

  let make_entry = |dir_id: DirId, path: &InternedPath| NativeWatchEntry {
    dir_id,
    logical_path: path.clone(),
    canonical_path: path.clone(),
    watch_path: path.clone(),
    #[cfg(not(target_os = "windows"))]
    parent_watches: smallvec::SmallVec::new(),
    #[cfg(not(target_os = "windows"))]
    active: false,
  };

  let parent = InternedPath::from("/r");
  let child = InternedPath::from("/r/a");
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let d_parent = dirs.insert(());
  let d_child = dirs.insert(());
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let w_parent = watches.insert(make_entry(d_parent, &parent));
  let w_child = watches.insert(make_entry(d_child, &child));

  // 1. Fold child NonRecursive -> parent Recursive: install parent before unwatching child.
  let mut active = InternedPathMap::default();
  active.insert(child.clone(), RecursiveMode::NonRecursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    parent.clone(),
    (RecursiveMode::Recursive, vec![w_parent, w_child]),
  );
  let mut ops = FakeOps::default();
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(parent.clone(), RecursiveMode::Recursive),
      Op::Unwatch(child.clone()),
    ]
  );

  // 2. Unfold parent Recursive -> child NonRecursive: install child before unwatching parent.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(child.clone(), (RecursiveMode::NonRecursive, vec![w_child]));
  let mut ops = FakeOps::default();
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(child.clone(), RecursiveMode::NonRecursive),
      Op::Unwatch(parent.clone()),
    ]
  );

  // 2b. Unfold with transient child watch failure: keep live parent Recursive until retry succeeds.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(child.clone(), (RecursiveMode::NonRecursive, vec![w_child]));
  let mut ops = FakeOps {
    ops: Vec::new(),
    fail_path: Some(child.clone()),
  };
  let mut errors = Vec::new();
  assert!(apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(active.get(&parent), Some(&RecursiveMode::Recursive));
  assert!(!active.contains_key(&child));
  assert_eq!(
    ops.ops,
    vec![Op::Watch(child.clone(), RecursiveMode::NonRecursive)]
  );
  ops.ops.clear();
  ops.fail_path = None;
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(active.get(&child), Some(&RecursiveMode::NonRecursive));
  assert!(!active.contains_key(&parent));
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(child.clone(), RecursiveMode::NonRecursive),
      Op::Unwatch(parent.clone()),
    ]
  );

  // 3. Same-path upgrade NonRecursive -> Recursive: replace in place without unwatching first.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::NonRecursive);
  let mut desired = InternedPathMap::default();
  desired.insert(parent.clone(), (RecursiveMode::Recursive, vec![w_parent]));
  let mut ops = FakeOps::default();
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(
    ops.ops,
    vec![Op::Watch(parent.clone(), RecursiveMode::Recursive)]
  );

  // 4. Recursive failure fallback keeps the existing child NonRecursive watch untouched.
  let mut active = InternedPathMap::default();
  active.insert(child.clone(), RecursiveMode::NonRecursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    parent.clone(),
    (RecursiveMode::Recursive, vec![w_parent, w_child]),
  );
  let mut ops = FakeOps {
    ops: Vec::new(),
    fail_path: Some(parent.clone()),
  };
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert_eq!(errors, vec![d_parent]);
  assert_eq!(active.get(&child), Some(&RecursiveMode::NonRecursive));
  assert!(!active.contains_key(&parent));
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(parent.clone(), RecursiveMode::Recursive),
      Op::Watch(parent, RecursiveMode::NonRecursive),
    ]
  );

  // 5. Recursive failure fallback preserves an existing Recursive watch covering descendants.
  let a = InternedPath::from("/r");
  let ab = InternedPath::from("/r/b");
  let abc = InternedPath::from("/r/b/c");
  let d_a = dirs.insert(());
  let d_ab = dirs.insert(());
  let d_abc = dirs.insert(());
  let w_a = watches.insert(make_entry(d_a, &a));
  let w_ab = watches.insert(make_entry(d_ab, &ab));
  let w_abc = watches.insert(make_entry(d_abc, &abc));
  let mut active = InternedPathMap::default();
  active.insert(ab.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    a.clone(),
    (RecursiveMode::Recursive, vec![w_a, w_ab, w_abc]),
  );
  let mut ops = FakeOps {
    ops: Vec::new(),
    fail_path: Some(a.clone()),
  };
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, (), _gone| errors.push(entry.dir_id),
  ));
  assert_eq!(errors, vec![d_a]);
  assert_eq!(active.get(&ab), Some(&RecursiveMode::Recursive));
  assert!(!active.contains_key(&a));
  assert!(!active.contains_key(&abc));
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(a.clone(), RecursiveMode::Recursive),
      Op::Watch(a, RecursiveMode::NonRecursive),
    ]
  );
}

pub fn verify_windows_watch_plan_reports_missing_dir_despite_covering_watch(
  existing_dir: &InternedPath,
  missing_dir: &InternedPath,
) {
  use notify::RecursiveMode;
  use rspack_paths::InternedPathMap;
  use slotmap::SlotMap;

  use crate::{
    event_source::native::{
      NativeWatchEntry, WindowsWatchOps, apply_windows_watch_plan, is_notify_dir_gone,
    },
    graph::{DirId, OsWatchId},
  };

  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  enum FailureKind {
    Transient,
    Missing,
  }

  #[derive(Debug, PartialEq, Eq)]
  enum Op {
    Watch(InternedPath, RecursiveMode),
    Unwatch(InternedPath),
  }

  #[derive(Default)]
  struct FakeOps {
    ops: Vec<Op>,
    failures: InternedPathMap<FailureKind>,
  }

  impl WindowsWatchOps for FakeOps {
    type Error = FailureKind;
    fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error> {
      self.ops.push(Op::Watch(path.clone(), mode));
      if let Some(kind) = self.failures.get(path) {
        Err(*kind)
      } else {
        Ok(())
      }
    }
    fn unwatch(&mut self, path: &InternedPath) {
      self.ops.push(Op::Unwatch(path.clone()));
    }
    fn is_dir_gone(&self, _: &NativeWatchEntry, err: &Self::Error) -> bool {
      *err == FailureKind::Missing
    }
  }

  let make_entry = |dir_id: DirId, path: &InternedPath| NativeWatchEntry {
    dir_id,
    logical_path: path.clone(),
    canonical_path: path.clone(),
    watch_path: path.clone(),
    #[cfg(not(target_os = "windows"))]
    parent_watches: smallvec::SmallVec::new(),
    #[cfg(not(target_os = "windows"))]
    active: false,
  };

  let parent = InternedPath::from("/r");
  let child = InternedPath::from("/r/a");
  let child_busy = InternedPath::from("/r/b");
  let child_sub = InternedPath::from("/r/a/sub");
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let d_parent = dirs.insert(());
  let d_child = dirs.insert(());
  let d_busy = dirs.insert(());
  let d_sub = dirs.insert(());
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let w_parent = watches.insert(make_entry(d_parent, &parent));
  let w_child = watches.insert(make_entry(d_child, &child));
  let w_busy = watches.insert(make_entry(d_busy, &child_busy));
  let w_sub = watches.insert(make_entry(d_sub, &child_sub));

  // 1. Unfold parent Recursive -> deleted child NonRecursive: report gone=true and unwatch parent.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(child.clone(), (RecursiveMode::NonRecursive, vec![w_child]));
  let mut ops = FakeOps::default();
  ops.failures.insert(child.clone(), FailureKind::Missing);
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, _, gone| errors.push((entry.dir_id, gone)),
  ));
  assert_eq!(errors, vec![(d_child, true)]);
  assert!(active.is_empty());
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(child.clone(), RecursiveMode::NonRecursive),
      Op::Unwatch(parent.clone()),
    ]
  );

  // 2. Mixed unfold parent Recursive -> deleted child + transient child: report gone child, keep parent for transient child.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(child.clone(), (RecursiveMode::NonRecursive, vec![w_child]));
  desired.insert(
    child_busy.clone(),
    (RecursiveMode::NonRecursive, vec![w_busy]),
  );
  let mut ops = FakeOps::default();
  ops.failures.insert(child.clone(), FailureKind::Missing);
  ops.failures.insert(child_busy, FailureKind::Transient);
  let mut errors = Vec::new();
  assert!(apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, _, gone| errors.push((entry.dir_id, gone)),
  ));
  assert_eq!(errors, vec![(d_child, true)]);
  assert_eq!(active.get(&parent), Some(&RecursiveMode::Recursive));
  assert!(!ops.ops.contains(&Op::Unwatch(parent.clone())));

  // 3. Narrow parent Recursive -> deleted subtree Recursive: report all missing members without redundant NonRecursive watch on root.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    child.clone(),
    (RecursiveMode::Recursive, vec![w_child, w_sub]),
  );
  let mut ops = FakeOps::default();
  ops.failures.insert(child.clone(), FailureKind::Missing);
  ops.failures.insert(child_sub, FailureKind::Missing);
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, _, gone| errors.push((entry.dir_id, gone)),
  ));
  assert_eq!(errors.len(), 2);
  assert!(errors.contains(&(d_child, true)));
  assert!(errors.contains(&(d_sub, true)));
  assert!(active.is_empty());
  assert_eq!(ops.ops.last(), Some(&Op::Unwatch(parent.clone())));
  assert!(
    !ops
      .ops
      .contains(&Op::Watch(child.clone(), RecursiveMode::NonRecursive))
  );

  // 4. Same-path downgrade Recursive -> NonRecursive when dir is deleted: report gone=true and unwatch.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::Recursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    parent.clone(),
    (RecursiveMode::NonRecursive, vec![w_parent]),
  );
  let mut ops = FakeOps::default();
  ops.failures.insert(parent.clone(), FailureKind::Missing);
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, _, gone| errors.push((entry.dir_id, gone)),
  ));
  assert_eq!(errors, vec![(d_parent, true)]);
  assert!(active.is_empty());
  assert_eq!(
    ops.ops,
    vec![
      Op::Watch(parent.clone(), RecursiveMode::NonRecursive),
      Op::Unwatch(parent.clone()),
    ]
  );

  // 5. Same-path upgrade NonRecursive -> Recursive when dir is deleted: report gone=true for all members and unwatch.
  let mut active = InternedPathMap::default();
  active.insert(parent.clone(), RecursiveMode::NonRecursive);
  let mut desired = InternedPathMap::default();
  desired.insert(
    parent.clone(),
    (RecursiveMode::Recursive, vec![w_parent, w_child]),
  );
  let mut ops = FakeOps::default();
  ops.failures.insert(parent.clone(), FailureKind::Missing);
  ops.failures.insert(child, FailureKind::Missing);
  let mut errors = Vec::new();
  assert!(!apply_windows_watch_plan(
    &mut active,
    &desired,
    &watches,
    &mut ops,
    |entry, _, gone| errors.push((entry.dir_id, gone)),
  ));
  assert_eq!(errors.len(), 2);
  assert!(errors.contains(&(d_parent, true)));
  assert!(errors.contains(&(d_child, true)));
  assert!(active.is_empty());
  assert_eq!(ops.ops.last(), Some(&Op::Unwatch(parent)));

  // 6. Real notify::Error classification against existing vs missing filesystem paths.
  let existing_entry = make_entry(d_parent, existing_dir);
  let missing_entry = make_entry(d_child, missing_dir);
  assert!(is_notify_dir_gone(
    &existing_entry,
    &notify::Error::path_not_found()
  ));
  assert!(is_notify_dir_gone(
    &existing_entry,
    &notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound))
  ));
  assert!(is_notify_dir_gone(
    &existing_entry,
    &notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotADirectory))
  ));
  assert!(!is_notify_dir_gone(
    &existing_entry,
    &notify::Error::generic("transient")
  ));
  assert!(!is_notify_dir_gone(
    &existing_entry,
    &notify::Error::io(std::io::Error::other("transient"))
  ));
  assert!(is_notify_dir_gone(
    &missing_entry,
    &notify::Error::generic("access denied during delete pending")
  ));
  assert!(is_notify_dir_gone(
    &missing_entry,
    &notify::Error::io(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
  ));
}
