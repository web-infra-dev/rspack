use rspack_paths::InternedPath;

pub fn verify_parent_watch_failure_does_not_bump_refcount() {
  use rspack_paths::InternedPathMap;

  use crate::event_source::watch_plan::install_parent_watches;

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
    event_source::{
      native::NativeWatchEntry,
      watch_plan::{WatchPlanOps, apply_watch_plan},
    },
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

  impl WatchPlanOps for FakeOps {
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
    parent_watches: smallvec::SmallVec::new(),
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
    event_source::{
      native::NativeWatchEntry,
      watch_plan::{WatchPlanOps, apply_watch_plan, is_notify_dir_gone},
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

  impl WatchPlanOps for FakeOps {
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
    parent_watches: smallvec::SmallVec::new(),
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
  assert!(!apply_watch_plan(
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
  assert!(apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
  assert!(!apply_watch_plan(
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
