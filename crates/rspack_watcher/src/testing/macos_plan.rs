use std::collections::HashMap;

use cow_utils::CowUtils;
use notify::{Error, ErrorKind, PathOp, RecursiveMode, UpdatePathsError};
use rspack_paths::{InternedPath, InternedPathMap, Utf8Path};
use slotmap::SlotMap;
use smallvec::SmallVec;

use crate::{
  event_source::{
    common::NativeWatchEntry,
    macos::{MacosBatchOps, flush_macos_plan, plan_macos_watches},
  },
  graph::{DirId, OsWatchId},
  paths::owner_path,
};

fn make_entry(dir_id: DirId, path: &str) -> NativeWatchEntry {
  let path = InternedPath::from(path);
  let mut parent_watches = SmallVec::new();
  if let Some(parent) = owner_path(&path)
    && parent != path
  {
    parent_watches.push(parent);
  }
  NativeWatchEntry {
    dir_id,
    logical_path: path.clone(),
    canonical_path: path.clone(),
    watch_path: path,
    parent_watches,
    active: false,
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RecordedOp {
  Watch(String, RecursiveMode),
  Unwatch(String),
}

#[derive(Default)]
struct FakeMacosOps {
  batches: Vec<Vec<RecordedOp>>,
  live: HashMap<String, RecursiveMode>,
  budget: Option<usize>,
  peak_roots: usize,
  fail_watch: HashMap<String, fn() -> Error>,
  fail_unwatch: HashMap<String, fn() -> Error>,
}

impl FakeMacosOps {
  fn root_count(&self) -> usize {
    self
      .live
      .keys()
      .filter(|path| {
        !self.live.iter().any(|(ancestor, mode)| {
          *mode == RecursiveMode::Recursive
            && ancestor != *path
            && Utf8Path::new(path).starts_with(Utf8Path::new(ancestor))
        })
      })
      .count()
  }
}

fn op_key(op: &PathOp) -> String {
  op.as_path()
    .to_string_lossy()
    .cow_replace('\\', "/")
    .into_owned()
}

impl MacosBatchOps for FakeMacosOps {
  fn update_paths(&mut self, ops: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>> {
    let recorded: Vec<RecordedOp> = ops
      .iter()
      .map(|op| {
        let key = op_key(op);
        match op {
          PathOp::Watch(_, cfg) => RecordedOp::Watch(key, cfg.recursive_mode()),
          PathOp::Unwatch(_) => RecordedOp::Unwatch(key),
          _ => unreachable!("unexpected PathOp variant"),
        }
      })
      .collect();
    self.batches.push(recorded);
    let mut iter = ops.into_iter();
    while let Some(op) = iter.next() {
      let key = op_key(&op);
      match &op {
        PathOp::Watch(_, config) => {
          if let Some(make_err) = self.fail_watch.get(&key) {
            return Err(Box::new(UpdatePathsError::new(
              make_err(),
              Some(op),
              iter.collect(),
            )));
          }
          let prev = self.live.insert(key.clone(), config.recursive_mode());
          let roots = self.root_count();
          if let Some(budget) = self.budget
            && roots > budget
          {
            match prev {
              Some(mode) => {
                self.live.insert(key, mode);
              }
              None => {
                self.live.remove(&key);
              }
            }
            return Err(Box::new(UpdatePathsError::new(
              Error::new(ErrorKind::MaxFilesWatch),
              Some(op),
              iter.collect(),
            )));
          }
          self.peak_roots = self.peak_roots.max(roots);
        }
        PathOp::Unwatch(_) => {
          if let Some(make_err) = self.fail_unwatch.get(&key) {
            return Err(Box::new(UpdatePathsError::new(
              make_err(),
              Some(op),
              iter.collect(),
            )));
          }
          let Some(prev) = self.live.remove(&key) else {
            return Err(Box::new(UpdatePathsError::new(
              Error::watch_not_found(),
              Some(op),
              iter.collect(),
            )));
          };
          let roots = self.root_count();
          if let Some(budget) = self.budget
            && roots > budget
          {
            self.live.insert(key, prev);
            return Err(Box::new(UpdatePathsError::new(
              Error::new(ErrorKind::MaxFilesWatch),
              Some(op),
              iter.collect(),
            )));
          }
          self.peak_roots = self.peak_roots.max(roots);
        }
        _ => unreachable!("unexpected PathOp variant"),
      }
    }
    Ok(())
  }

  fn is_dir_gone(&self, _: &NativeWatchEntry, err: &Error) -> bool {
    matches!(err.kind, ErrorKind::PathNotFound)
  }
}

pub fn verify_macos_parent_watches_respect_budget_limit() {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  for i in 0..12 {
    let dir_id = dirs.insert(());
    watches.insert(make_entry(dir_id, &format!("/repo/p{i:02}/leaf")));
  }
  let active = InternedPathMap::default();
  let limit = 20;
  let desired = plan_macos_watches(&watches, &active, limit, false, |_| false);
  assert!(
    desired.len() <= limit,
    "desired roots ({}) exceeded macOS limit ({limit}): {:?}",
    desired.len(),
    desired.keys().collect::<Vec<_>>()
  );
  // Every watched leaf must be covered either directly or by a Recursive ancestor.
  for entry in watches.values() {
    let covered = desired.iter().any(|(root, (mode, _))| {
      *root == entry.watch_path
        || (*mode == RecursiveMode::Recursive
          && entry.watch_path.as_path().starts_with(root.as_path()))
    });
    assert!(covered, "entry {:?} was not covered", entry.watch_path);
  }
}

pub fn verify_macos_batch_hysteresis_and_narrowing() {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let mut ids = Vec::new();
  for i in 0..4 {
    let d = dirs.insert(());
    ids.push(watches.insert(make_entry(d, &format!("/repo/g/d{i}"))));
  }

  let mut active = InternedPathMap::default();
  let mut effective_limit = 6;
  let mut ops = FakeMacosOps::default();
  let mut errors = Vec::new();

  // 4 dirs + 1 shared parent (/repo/g) = 5 <= 6: single NonRecursive batch.
  assert!(!flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(ops.batches.len(), 1);
  assert_eq!(active.len(), 5);

  // Add 2 more dirs -> 7 > 6: folds to /repo/g (Recursive) + /repo (NonRecursive)
  // in ONE batch, installing Recursive before unwatching children.
  for i in 4..6 {
    let d = dirs.insert(());
    ids.push(watches.insert(make_entry(d, &format!("/repo/g/d{i}"))));
  }
  ops.batches.clear();
  assert!(!flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  ));
  assert!(errors.is_empty());
  assert_eq!(ops.batches.len(), 1);
  assert_eq!(
    active.get(&InternedPath::from("/repo/g")),
    Some(&RecursiveMode::Recursive)
  );
  // First op in the fold batch must be Watch(/repo/g, Recursive).
  assert_eq!(
    ops.batches[0][0],
    RecordedOp::Watch("/repo/g".into(), RecursiveMode::Recursive)
  );

  // Release 4 dirs, leaving 2 dirs under /repo/g: hysteresis keeps /repo/g
  // Recursive with zero update_paths calls.
  for id in ids.drain(2..) {
    watches.remove(id);
  }
  ops.batches.clear();
  assert!(!flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  ));
  assert!(
    ops.batches.is_empty(),
    "expected no stream rebuild when >= 2 members remain"
  );
  assert_eq!(
    active.get(&InternedPath::from("/repo/g")),
    Some(&RecursiveMode::Recursive)
  );

  // Release 1 more dir, leaving 1 dir (/repo/g/d0): narrows cleanly to NonRecursive.
  watches.remove(ids.pop().expect("remaining watch id"));
  ops.batches.clear();
  assert!(!flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  ));
  assert_eq!(ops.batches.len(), 1);
  assert_eq!(
    active.get(&InternedPath::from("/repo/g/d0")),
    Some(&RecursiveMode::NonRecursive)
  );
  assert_eq!(
    active.get(&InternedPath::from("/repo/g")),
    Some(&RecursiveMode::NonRecursive)
  );
}

pub fn verify_macos_max_files_watch_tightens_plan() {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  for group in ["a", "b", "c"] {
    for i in 0..4 {
      let d = dirs.insert(());
      watches.insert(make_entry(d, &format!("/repo/{group}/d{i}")));
    }
  }

  let mut active = InternedPathMap::default();
  let mut effective_limit = 20;
  let mut ops = FakeMacosOps {
    budget: Some(5),
    ..Default::default()
  };
  let mut errors = Vec::new();

  assert!(!flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  ));
  assert!(
    errors.is_empty(),
    "expected tightening to recover from MaxFilesWatch without errors"
  );
  assert!(ops.peak_roots <= 5);
  assert!(ops.root_count() <= 5);
  assert!(effective_limit < 20);
  // Every watched dir must now be covered by an active watch in FakeMacosOps.
  for entry in watches.values() {
    let target = entry.watch_path.as_str();
    let covered = ops.live.iter().any(|(root, mode)| {
      root == target
        || (*mode == RecursiveMode::Recursive
          && Utf8Path::new(target).starts_with(Utf8Path::new(root)))
    });
    assert!(covered, "entry {target} missing after tightening");
  }
}

pub fn verify_macos_non_limit_errors_and_unwatch_sync() {
  let mut dirs: SlotMap<DirId, ()> = SlotMap::with_key();
  let mut watches: SlotMap<OsWatchId, NativeWatchEntry> = SlotMap::with_key();
  let d1 = dirs.insert(());
  let d2 = dirs.insert(());
  let d3 = dirs.insert(());
  let d4 = dirs.insert(());
  watches.insert(make_entry(d1, "/repo/g/a"));
  watches.insert(make_entry(d2, "/repo/g/b"));
  watches.insert(make_entry(d3, "/repo/g/c"));
  watches.insert(make_entry(d4, "/repo/other/x"));

  // Pre-seed /repo/g/a as active NonRecursive and /repo/stale as an unwatched leftover.
  let mut active = InternedPathMap::default();
  active.insert(InternedPath::from("/repo/g/a"), RecursiveMode::NonRecursive);
  active.insert(
    InternedPath::from("/repo/stale"),
    RecursiveMode::NonRecursive,
  );

  let mut ops = FakeMacosOps::default();
  ops
    .live
    .insert("/repo/g/a".into(), RecursiveMode::NonRecursive);
  ops
    .live
    .insert("/repo/stale".into(), RecursiveMode::NonRecursive);
  ops.fail_watch.insert("/repo/g".into(), || {
    Error::io(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
  });
  ops.fail_unwatch.insert("/repo/stale".into(), || {
    Error::generic("transient unwatch error")
  });

  let mut effective_limit = 4;
  let mut errors = Vec::new();
  let retained_fallback = flush_macos_plan(
    &mut active,
    &watches,
    &mut effective_limit,
    &mut ops,
    |_| false,
    |e, _, _| errors.push(e.dir_id),
  );
  assert!(
    errors.is_empty(),
    "expected member fallback to succeed: {errors:?}"
  );
  // Failed unwatch must stay in `active` (no state desync) and request retry.
  assert!(retained_fallback);
  assert!(active.contains_key(&InternedPath::from("/repo/stale")));
  // Existing /repo/g/a was preserved; /repo/g/b, /repo/g/c, /repo/other/x were watched.
  for expected in ["/repo/g/a", "/repo/g/b", "/repo/g/c", "/repo/other/x"] {
    assert_eq!(
      active.get(&InternedPath::from(expected)),
      Some(&RecursiveMode::NonRecursive),
      "expected {expected} to be active NonRecursive, got {active:?}"
    );
  }
}
