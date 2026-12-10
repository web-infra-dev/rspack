use std::sync::Arc;

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::{
  AttachEvent, DirResolution, FileResolution, LogicalEntryKind, SubscriptionDelta,
  SubscriptionState,
};
use crate::{
  FsEventKind, directory_watcher::WatcherSubKind, link_resolver::LinkResolver,
  watcher_manager::normalize_dir_path,
};

#[derive(Default)]
struct RemovedTargets {
  files: InternedPathSet,
  directories: InternedPathSet,
  missing: InternedPathSet,
}

impl RemovedTargets {
  fn entry_set_mut(&mut self, kind: LogicalEntryKind) -> &mut InternedPathSet {
    match kind {
      LogicalEntryKind::File => &mut self.files,
      LogicalEntryKind::Missing => &mut self.missing,
    }
  }
}

#[derive(Default)]
struct LogicalEventDeduper {
  emitted_change: bool,
  emitted_remove: bool,
}

impl LogicalEventDeduper {
  fn push_self(&mut self, events: &mut Vec<AttachEvent>, dep: &InternedPath, kind: FsEventKind) {
    let slot = match kind {
      FsEventKind::Remove => &mut self.emitted_remove,
      FsEventKind::Change | FsEventKind::Create => &mut self.emitted_change,
    };
    if !*slot {
      *slot = true;
      events.push(AttachEvent {
        dep: dep.clone(),
        raw: dep.clone(),
        kind,
      });
    }
  }

  fn mark_change(&mut self) {
    self.emitted_change = true;
  }
}

pub(super) struct UpdateBatch<'a> {
  state: &'a SubscriptionState,
  start_ms: u64,
  base_dir: Option<PathBuf>,
  resolver: Option<LinkResolver>,
  seen_scan_dirs: InternedPathSet,
  dirs_to_scan: Vec<InternedPath>,
  attach_events: Vec<AttachEvent>,
  removed: RemovedTargets,
}

impl<'a> UpdateBatch<'a> {
  pub(super) fn new(state: &'a SubscriptionState, start_ms: u64) -> Self {
    Self {
      state,
      start_ms,
      base_dir: None,
      resolver: state.manager.follow_symlinks.then(LinkResolver::default),
      seen_scan_dirs: InternedPathSet::default(),
      dirs_to_scan: Vec::new(),
      attach_events: Vec::new(),
      removed: RemovedTargets::default(),
    }
  }

  pub(super) async fn apply(
    mut self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> SubscriptionDelta {
    let added_dir_candidates = self.absolutize_all(directories.0);
    let defer_dir_prune = !added_dir_candidates.is_empty();

    self.apply_removals(files.1, directories.1, missing.1);

    let added_files = self.add_entries(files.0, LogicalEntryKind::File).await;
    let added_directories = self.add_directories(added_dir_candidates).await;
    let added_missing = self.add_entries(missing.0, LogicalEntryKind::Missing).await;

    self.suppress_masked_removals(&added_missing);
    let deferred_prune = self.prune_removed(defer_dir_prune).await;

    SubscriptionDelta {
      added_files,
      added_directories,
      added_missing,
      dirs_to_scan: self.dirs_to_scan,
      attach_events: self.attach_events,
      deferred_prune,
    }
  }

  fn absolutize(&mut self, path: InternedPath) -> InternedPath {
    if path.is_absolute() {
      return path;
    }
    let dir = self.base_dir.get_or_insert_with(|| {
      std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
    });
    InternedPath::from(dir.join(path.as_path()))
  }

  fn absolutize_all(&mut self, paths: Vec<InternedPath>) -> Vec<InternedPath> {
    paths
      .into_iter()
      .map(|path| self.absolutize(path))
      .collect()
  }

  fn queue_scan_dir(&mut self, dir: InternedPath) {
    if self.seen_scan_dirs.insert(dir.clone()) {
      self.dirs_to_scan.push(dir);
    }
  }

  fn apply_removals(
    &mut self,
    removed_files: Vec<InternedPath>,
    removed_directories: Vec<InternedPath>,
    removed_missing: Vec<InternedPath>,
  ) {
    for path in removed_files {
      let path = self.absolutize(path);
      self.remove_entry(LogicalEntryKind::File, &path);
    }
    for path in removed_missing {
      let path = self.absolutize(path);
      self.remove_entry(LogicalEntryKind::Missing, &path);
    }
    for path in removed_directories {
      let path = self.absolutize(path);
      self.remove_directory(&path);
    }
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, logical_path: &InternedPath) {
    let Some(res) = self.state.lock_logical().remove_entry(kind, logical_path) else {
      return;
    };
    let tracker = self.state.entry_tracker(kind);
    let watcher_kind = kind.as_watcher_kind();
    let removed_targets = self.removed.entry_set_mut(kind);
    for target in res.as_slice(logical_path) {
      tracker.remove_target(target);
      self
        .state
        .manager
        .remove_file_subscription(target, watcher_kind, logical_path);
      removed_targets.insert(target.clone());
    }
  }

  fn remove_directory(&mut self, logical_path: &InternedPath) {
    let Some(res) = self.state.lock_logical().remove_directory(logical_path) else {
      return;
    };
    if let Some(target) = res.target(logical_path) {
      self.state.directories.remove_target(target);
      self
        .state
        .manager
        .remove_directory_subscription(target, logical_path);
      self.removed.directories.insert(target.clone());
    }
    for hop in res.hops() {
      self.state.files.remove_target(hop);
      self
        .state
        .manager
        .remove_file_subscription(hop, WatcherSubKind::DirectoryHop, logical_path);
      self.removed.files.insert(hop.clone());
    }
  }

  async fn resolve_file_targets(&mut self, logical_path: &InternedPath) -> FileResolution {
    let Some(resolver) = self.resolver.as_mut() else {
      return FileResolution::Direct;
    };
    let resolved = resolver.resolve(logical_path);
    let mut targets = Vec::with_capacity(resolved.len());
    for inner in resolved.iter() {
      if inner == logical_path || !self.state.manager.is_ignored_path(inner.as_ref()).await {
        targets.push(inner.clone());
      }
    }
    if targets.as_slice() == std::slice::from_ref(logical_path) {
      FileResolution::Direct
    } else {
      FileResolution::Targets(Arc::from(targets))
    }
  }

  async fn resolve_directory_targets(&mut self, logical_path: &InternedPath) -> DirResolution {
    let Some(resolver) = self.resolver.as_mut() else {
      return DirResolution::Direct;
    };
    let norm_logical = normalize_dir_path(logical_path);
    let resolved = resolver.resolve(logical_path);
    let mut target = None;
    let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
    for (idx, inner) in resolved.iter().enumerate() {
      let accepted =
        *inner == norm_logical || !self.state.manager.is_ignored_path(inner.as_ref()).await;
      if accepted {
        if idx == 0 {
          target = Some(inner.clone());
        } else {
          hops.push(inner.clone());
        }
      }
    }
    if hops.is_empty() && target.as_ref() == Some(logical_path) {
      DirResolution::Direct
    } else {
      DirResolution::Resolved {
        target,
        hops: Arc::from(hops),
      }
    }
  }

  fn attach_entry_target(
    &mut self,
    target: &InternedPath,
    sub_kind: WatcherSubKind,
    logical_path: &InternedPath,
  ) -> Option<FsEventKind> {
    self.state.watcher_tracker(sub_kind).add_target(target);
    let outcome = self
      .state
      .manager
      .attach_file(target, sub_kind, logical_path, self.start_ms)?;
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.dir);
    }
    outcome.event.map(|(_, ev_kind)| ev_kind)
  }

  async fn add_entries(
    &mut self,
    paths: Vec<InternedPath>,
    kind: LogicalEntryKind,
  ) -> Vec<InternedPath> {
    let watcher_kind = kind.as_watcher_kind();
    let mut added = Vec::new();
    for path in paths {
      let path = self.absolutize(path);
      let already_watched = self.state.lock_logical().contains_entry(kind, &path);
      if already_watched || self.state.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let resolution = self.resolve_file_targets(&path).await;
      if !self
        .state
        .lock_logical()
        .insert_entry(kind, path.clone(), resolution.clone())
      {
        continue;
      }
      let mut deduper = LogicalEventDeduper::default();
      for target in resolution.as_slice(&path) {
        if let Some(ev_kind) = self.attach_entry_target(target, watcher_kind, &path) {
          deduper.push_self(&mut self.attach_events, &path, ev_kind);
        }
      }
      added.push(path);
    }
    added
  }

  async fn add_directories(&mut self, paths: Vec<InternedPath>) -> Vec<InternedPath> {
    let mut added = Vec::new();
    for path in paths {
      let already_watched = self.state.lock_logical().contains_directory(&path);
      if already_watched || self.state.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let resolution = self.resolve_directory_targets(&path).await;
      if !self
        .state
        .lock_logical()
        .insert_directory(path.clone(), resolution.clone())
      {
        continue;
      }
      self.attach_directory_resolution(&path, &resolution);
      added.push(path);
    }
    added
  }

  fn attach_directory_resolution(&mut self, logical_path: &InternedPath, res: &DirResolution) {
    let mut deduper = LogicalEventDeduper::default();
    if let Some(target) = res.target(logical_path) {
      self.state.directories.add_target(target);
      let outcome = self
        .state
        .manager
        .attach_directory(target, logical_path, self.start_ms);
      for (ev_path, ev_kind) in outcome.events {
        if ev_kind == FsEventKind::Remove && normalize_dir_path(&ev_path) == outcome.norm {
          deduper.push_self(&mut self.attach_events, logical_path, FsEventKind::Remove);
        } else {
          if ev_path == *logical_path && ev_kind != FsEventKind::Remove {
            deduper.mark_change();
          }
          self.attach_events.push(AttachEvent {
            dep: logical_path.clone(),
            raw: ev_path,
            kind: ev_kind,
          });
        }
      }
      if outcome.needs_initial_scan {
        self.queue_scan_dir(outcome.norm);
      } else if !outcome.nested_subdirs.is_empty() {
        let (sub_dirs_to_scan, sub_events) = self.state.manager.attach_existing_nested_subdirs(
          &outcome.norm,
          outcome.nested_subdirs,
          self.start_ms,
        );
        for (ev_path, ev_kind) in sub_events {
          self.attach_events.push(AttachEvent {
            dep: logical_path.clone(),
            raw: ev_path,
            kind: ev_kind,
          });
        }
        for sub in sub_dirs_to_scan {
          self.queue_scan_dir(sub);
        }
      }
    }
    for hop in res.hops() {
      if let Some(ev_kind) =
        self.attach_entry_target(hop, WatcherSubKind::DirectoryHop, logical_path)
      {
        deduper.push_self(&mut self.attach_events, logical_path, ev_kind);
      }
    }
  }

  fn suppress_masked_removals(&mut self, added_missing: &[InternedPath]) {
    if added_missing.is_empty()
      || !self
        .attach_events
        .iter()
        .any(|ev| ev.kind == FsEventKind::Remove)
    {
      return;
    }
    let missing_norm: InternedPathSet = added_missing.iter().map(normalize_dir_path).collect();
    let logical = self.state.lock_logical();
    self.attach_events.retain(|ev| {
      ev.kind != FsEventKind::Remove
        || (!logical.contains_entry(LogicalEntryKind::Missing, &ev.dep)
          && !missing_norm.contains(&normalize_dir_path(&ev.dep)))
    });
  }

  async fn prune_removed(&mut self, defer_dir_prune: bool) -> Vec<InternedPath> {
    let mut deferred_prune = Vec::new();
    for target in std::mem::take(&mut self.removed.directories) {
      if let Some(norm) = self
        .state
        .manager
        .prune_directory(&target, defer_dir_prune)
        .await
      {
        deferred_prune.push(norm);
      }
    }
    for target in std::mem::take(&mut self.removed.files) {
      self
        .state
        .manager
        .prune_file_record(&target, WatcherSubKind::File);
    }
    for target in std::mem::take(&mut self.removed.missing) {
      self
        .state
        .manager
        .prune_file_record(&target, WatcherSubKind::Missing);
    }
    deferred_prune
  }
}
