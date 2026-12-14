use std::sync::Arc;

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::{
  AttachEvent, DirResolution, FileResolution, LogicalEntryKind, SubscriptionDelta,
  SubscriptionState,
};
use crate::{
  FsEventKind,
  directory_watcher::WatcherSubKind,
  link_resolver::LinkResolver,
  paths::{LogicalPath, TargetPath, TargetPathSet, TargetRef},
  watcher_manager::normalize_dir_path,
};

/// Minimum positive start time used when a newly bound symlink target was not
/// already covered by the triggering event, forcing attach checks to report
/// aged files on disk without matching `start_time > 1` directory-mtime probes.
const FORCE_CATCHUP_START_TIME: u64 = 1;

#[derive(Default)]
struct PruneCandidates {
  files: TargetPathSet,
  directories: TargetPathSet,
  missing: TargetPathSet,
}

impl PruneCandidates {
  fn entry_set_mut(&mut self, kind: LogicalEntryKind) -> &mut TargetPathSet {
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
  fn push_self(&mut self, events: &mut Vec<AttachEvent>, dep: &LogicalPath, kind: FsEventKind) {
    let slot = match kind {
      FsEventKind::Remove => &mut self.emitted_remove,
      FsEventKind::Change | FsEventKind::Create => &mut self.emitted_change,
    };
    if !*slot {
      *slot = true;
      events.push(AttachEvent {
        dep: dep.clone(),
        raw: dep.as_interned().clone(),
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
  prune_candidates: PruneCandidates,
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
      prune_candidates: PruneCandidates::default(),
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

    let _added_files = self.add_entries(files.0, LogicalEntryKind::File).await;
    let _added_directories = self.add_directories(added_dir_candidates).await;
    let added_missing = self.add_entries(missing.0, LogicalEntryKind::Missing).await;

    self.suppress_masked_removals(&added_missing);
    let deferred_prune = self.prune_removed(defer_dir_prune).await;

    SubscriptionDelta {
      #[cfg(feature = "testing")]
      added_files: _added_files,
      #[cfg(feature = "testing")]
      added_directories: _added_directories,
      #[cfg(feature = "testing")]
      added_missing,
      dirs_to_scan: self.dirs_to_scan,
      attach_events: self.attach_events,
      deferred_prune,
    }
  }

  fn absolutize(&mut self, path: InternedPath) -> LogicalPath {
    if path.is_absolute() {
      return LogicalPath::new(path);
    }
    let dir = self.base_dir.get_or_insert_with(|| {
      std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
    });
    LogicalPath::new(InternedPath::from(dir.join(path.as_path())))
  }

  fn absolutize_all(&mut self, paths: Vec<InternedPath>) -> Vec<LogicalPath> {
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
      let logical_path = self.absolutize(path);
      self.remove_entry(LogicalEntryKind::File, &logical_path);
    }
    for path in removed_missing {
      let logical_path = self.absolutize(path);
      self.remove_entry(LogicalEntryKind::Missing, &logical_path);
    }
    for path in removed_directories {
      let logical_path = self.absolutize(path);
      self.remove_directory(&logical_path);
    }
  }

  fn record_entry_hops(&self, logical: &LogicalPath, res: &FileResolution) {
    if matches!(res, FileResolution::Direct) {
      return;
    }
    self.state.record_hops(|add| res.for_each_hop(logical, add));
  }

  fn unrecord_entry_hops(&self, logical: &LogicalPath, res: &FileResolution) {
    if matches!(res, FileResolution::Direct) {
      return;
    }
    self
      .state
      .unrecord_hops(|remove| res.for_each_hop(logical, remove));
  }

  fn record_dir_hops(&self, res: &DirResolution) {
    let hops = res.hops();
    if hops.is_empty() {
      return;
    }
    self.state.record_hops(|add| {
      for hop in hops {
        add(hop.as_interned());
      }
    });
  }

  fn unrecord_dir_hops(&self, res: &DirResolution) {
    let hops = res.hops();
    if hops.is_empty() {
      return;
    }
    self.state.unrecord_hops(|remove| {
      for hop in hops {
        remove(hop.as_interned());
      }
    });
  }

  fn detach_entry_target(
    &mut self,
    kind: LogicalEntryKind,
    target: TargetPath,
    logical_path: &LogicalPath,
  ) {
    self
      .state
      .entry_tracker(kind)
      .remove_target(target.as_ref());
    self.state.manager.remove_file_subscription(
      target.as_ref(),
      kind.as_watcher_kind(),
      logical_path,
    );
    self.prune_candidates.entry_set_mut(kind).insert(target);
  }

  fn detach_directory_target(&mut self, target: TargetPath, logical_path: &LogicalPath) {
    self.state.directories.remove_target(target.as_ref());
    self
      .state
      .manager
      .remove_directory_subscription(target.as_ref(), logical_path);
    self.prune_candidates.directories.insert(target);
  }

  fn detach_dir_hop(&mut self, hop: TargetPath, logical_path: &LogicalPath) {
    self.state.files.remove_target(hop.as_ref());
    self.state.manager.remove_file_subscription(
      hop.as_ref(),
      WatcherSubKind::DirectoryHop,
      logical_path,
    );
    self.prune_candidates.files.insert(hop);
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, logical_path: &LogicalPath) {
    let Some(res) = self.state.lock_logical().remove_entry(kind, logical_path) else {
      return;
    };
    self.unrecord_entry_hops(logical_path, &res);
    res.for_each_target(logical_path, |target| {
      self.detach_entry_target(kind, target.to_owned(), logical_path);
    });
  }

  fn remove_directory(&mut self, logical_path: &LogicalPath) {
    let Some(res) = self.state.lock_logical().remove_directory(logical_path) else {
      return;
    };
    self.unrecord_dir_hops(&res);
    if let Some(target) = res.target(logical_path) {
      self.detach_directory_target(target.to_owned(), logical_path);
    }
    for hop in res.hops() {
      self.detach_dir_hop(hop.clone(), logical_path);
    }
  }

  async fn resolve_file_targets(&mut self, logical_path: &LogicalPath) -> FileResolution {
    let Some(resolver) = self.resolver.as_mut() else {
      return FileResolution::Direct;
    };
    let resolved = resolver.resolve(logical_path.as_interned());
    if resolved.len() == 1 && &resolved[0] == logical_path.as_interned() {
      return FileResolution::Direct;
    }
    let mut targets = Vec::with_capacity(resolved.len());
    for inner in resolved.iter() {
      if inner == logical_path.as_interned()
        || !self.state.manager.is_ignored_path(inner.as_path()).await
      {
        targets.push(TargetPath::new(inner.clone()));
      }
    }
    if targets.len() == 1 && targets[0].same_spelling_as(logical_path) {
      FileResolution::Direct
    } else {
      // Filtering the real file must not turn the first surviving hop into the target.
      let first_is_target = targets
        .first()
        .is_some_and(|t| t.as_interned() == &resolved[0]);
      FileResolution::Targets {
        targets: Arc::from(targets),
        first_is_target,
      }
    }
  }

  async fn resolve_directory_targets(&mut self, logical_path: &LogicalPath) -> DirResolution {
    let Some(resolver) = self.resolver.as_mut() else {
      return DirResolution::Direct;
    };
    let norm_logical = logical_path.normalized_dir();
    let resolved = resolver.resolve(logical_path.as_interned());
    if resolved.len() == 1
      && resolved[0] == norm_logical
      && &resolved[0] == logical_path.as_interned()
    {
      return DirResolution::Direct;
    }
    let mut target = None;
    let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
    for (idx, inner) in resolved.iter().enumerate() {
      let accepted =
        *inner == norm_logical || !self.state.manager.is_ignored_path(inner.as_ref()).await;
      if accepted {
        let physical = TargetPath::new(inner.clone());
        if idx == 0 {
          target = Some(physical);
        } else {
          hops.push(physical);
        }
      }
    }
    if hops.is_empty()
      && target
        .as_ref()
        .is_some_and(|resolved_target| resolved_target.same_spelling_as(logical_path))
    {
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
    target: TargetRef<'_>,
    sub_kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_ms: u64,
  ) -> Option<FsEventKind> {
    self.state.watcher_tracker(sub_kind).add_target(target);
    let outcome = self
      .state
      .manager
      .attach_file(target, sub_kind, logical_path, start_ms)?;
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.dir);
    }
    outcome.event.map(|(_, ev_kind)| ev_kind)
  }

  async fn add_entries(
    &mut self,
    paths: Vec<InternedPath>,
    kind: LogicalEntryKind,
  ) -> Vec<LogicalPath> {
    let watcher_kind = kind.as_watcher_kind();
    let mut added = Vec::new();
    for path in paths {
      let logical_path = self.absolutize(path);
      let already_watched = self
        .state
        .lock_logical()
        .contains_entry(kind, &logical_path);
      if already_watched
        || self
          .state
          .manager
          .is_ignored_path(logical_path.as_path())
          .await
      {
        continue;
      }
      let resolution = self.resolve_file_targets(&logical_path).await;
      if !self
        .state
        .lock_logical()
        .insert_entry(kind, logical_path.clone(), resolution.clone())
      {
        continue;
      }
      self.record_entry_hops(&logical_path, &resolution);
      let mut deduper = LogicalEventDeduper::default();
      let start_ms = self.start_ms;
      resolution.for_each_target(&logical_path, |target| {
        if let Some(ev_kind) =
          self.attach_entry_target(target, watcher_kind, &logical_path, start_ms)
        {
          deduper.push_self(&mut self.attach_events, &logical_path, ev_kind);
        }
      });
      if cfg!(feature = "testing") || kind == LogicalEntryKind::Missing {
        added.push(logical_path);
      }
    }
    added
  }

  async fn add_directories(&mut self, paths: Vec<LogicalPath>) -> Vec<LogicalPath> {
    #[cfg(feature = "testing")]
    let mut added = Vec::new();
    for logical_path in paths {
      let already_watched = self.state.lock_logical().contains_directory(&logical_path);
      if already_watched
        || self
          .state
          .manager
          .is_ignored_path(logical_path.as_path())
          .await
      {
        continue;
      }
      let resolution = self.resolve_directory_targets(&logical_path).await;
      if !self
        .state
        .lock_logical()
        .insert_directory(logical_path.clone(), resolution.clone())
      {
        continue;
      }
      self.record_dir_hops(&resolution);
      self.attach_directory_resolution(&logical_path, &resolution, self.start_ms);
      #[cfg(feature = "testing")]
      added.push(logical_path);
    }
    #[cfg(feature = "testing")]
    {
      added
    }
    #[cfg(not(feature = "testing"))]
    {
      Vec::new()
    }
  }

  fn attach_directory_target(
    &mut self,
    logical_path: &LogicalPath,
    target: TargetRef<'_>,
    start_ms: u64,
    deduper: &mut LogicalEventDeduper,
  ) {
    self.state.directories.add_target(target);
    let outcome = self
      .state
      .manager
      .attach_directory(target, logical_path, start_ms);
    for (ev_path, ev_kind) in outcome.events {
      if ev_kind == FsEventKind::Remove && normalize_dir_path(&ev_path) == outcome.norm {
        deduper.push_self(&mut self.attach_events, logical_path, FsEventKind::Remove);
      } else {
        if ev_path == *logical_path.as_interned() && ev_kind != FsEventKind::Remove {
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
        start_ms,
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

  fn attach_directory_resolution(
    &mut self,
    logical_path: &LogicalPath,
    res: &DirResolution,
    start_ms: u64,
  ) {
    let mut deduper = LogicalEventDeduper::default();
    if let Some(target) = res.target(logical_path) {
      self.attach_directory_target(logical_path, target, start_ms, &mut deduper);
    }
    for hop in res.hops() {
      if let Some(ev_kind) = self.attach_entry_target(
        hop.as_ref(),
        WatcherSubKind::DirectoryHop,
        logical_path,
        start_ms,
      ) {
        deduper.push_self(&mut self.attach_events, logical_path, ev_kind);
      }
    }
  }

  pub(super) async fn refresh_for_path(
    mut self,
    changed_path: &InternedPath,
  ) -> Option<SubscriptionDelta> {
    let changed_norm = normalize_dir_path(changed_path);
    let affected = self
      .state
      .lock_logical()
      .collect_affected_by_symlink_change(&changed_norm);
    if affected.is_empty() {
      return None;
    }

    let mut any_changed = false;
    let mut rebound_missing = Vec::new();
    for (kind, logical, old_res) in affected.entries {
      if self
        .refresh_entry(kind, &logical, &old_res, &changed_norm)
        .await
      {
        if matches!(kind, LogicalEntryKind::Missing) {
          rebound_missing.push(logical);
        }
        any_changed = true;
      }
    }
    for (logical, old_res) in affected.directories {
      if self
        .refresh_directory(&logical, &old_res, &changed_norm)
        .await
      {
        any_changed = true;
      }
    }

    if !any_changed {
      return None;
    }

    self.suppress_masked_removals(&rebound_missing);
    let deferred_prune = self.prune_removed(!self.dirs_to_scan.is_empty()).await;
    Some(SubscriptionDelta {
      #[cfg(feature = "testing")]
      added_files: Vec::new(),
      #[cfg(feature = "testing")]
      added_directories: Vec::new(),
      #[cfg(feature = "testing")]
      added_missing: Vec::new(),
      dirs_to_scan: self.dirs_to_scan,
      attach_events: self.attach_events,
      deferred_prune,
    })
  }

  async fn refresh_entry(
    &mut self,
    kind: LogicalEntryKind,
    logical: &LogicalPath,
    old_res: &FileResolution,
    changed_norm: &InternedPath,
  ) -> bool {
    let new_res = self.resolve_file_targets(logical).await;
    if new_res == *old_res {
      return false;
    }
    if !self
      .state
      .lock_logical()
      .replace_entry(kind, logical, old_res, new_res.clone())
    {
      return false;
    }
    self.unrecord_entry_hops(logical, old_res);
    self.record_entry_hops(logical, &new_res);

    let mut old_targets = TargetPathSet::default();
    old_res.for_each_target(logical, |t| {
      old_targets.insert(t.to_owned());
    });
    let mut new_targets = TargetPathSet::default();
    new_res.for_each_target(logical, |t| {
      new_targets.insert(t.to_owned());
    });

    let already_notified = old_res.contains_normalized_target(logical, changed_norm);
    let attach_start = if already_notified {
      self.start_ms
    } else {
      FORCE_CATCHUP_START_TIME
    };
    let watcher_kind = kind.as_watcher_kind();
    let mut deduper = LogicalEventDeduper::default();
    for target in &new_targets {
      if !old_targets.contains(target)
        && let Some(ev_kind) =
          self.attach_entry_target(target.as_ref(), watcher_kind, logical, attach_start)
      {
        deduper.push_self(&mut self.attach_events, logical, ev_kind);
      }
    }
    for target in old_targets {
      if !new_targets.contains(&target) {
        self.detach_entry_target(kind, target, logical);
      }
    }
    true
  }

  async fn refresh_directory(
    &mut self,
    logical: &LogicalPath,
    old_res: &DirResolution,
    changed_norm: &InternedPath,
  ) -> bool {
    let new_res = self.resolve_directory_targets(logical).await;
    if new_res == *old_res {
      return false;
    }
    if !self
      .state
      .lock_logical()
      .replace_directory(logical, old_res, new_res.clone())
    {
      return false;
    }
    self.unrecord_dir_hops(old_res);
    self.record_dir_hops(&new_res);

    let old_target = old_res.target(logical).map(TargetRef::to_owned);
    let new_target = new_res.target(logical).map(TargetRef::to_owned);
    let already_notified = old_res.contains_normalized_hop(changed_norm)
      || old_target
        .as_ref()
        .is_some_and(|t| normalize_dir_path(t.as_interned()) == *changed_norm);
    let attach_start = if already_notified {
      self.start_ms
    } else {
      FORCE_CATCHUP_START_TIME
    };

    let mut deduper = LogicalEventDeduper::default();
    if old_target != new_target {
      if let Some(target) = new_target.as_ref() {
        self.attach_directory_target(logical, target.as_ref(), attach_start, &mut deduper);
      }
      if let Some(target) = old_target {
        self.detach_directory_target(target, logical);
      }
    }

    let old_hops = old_res.hops();
    let new_hops = new_res.hops();
    for hop in new_hops {
      if !old_hops.contains(hop)
        && let Some(ev_kind) = self.attach_entry_target(
          hop.as_ref(),
          WatcherSubKind::DirectoryHop,
          logical,
          attach_start,
        )
      {
        deduper.push_self(&mut self.attach_events, logical, ev_kind);
      }
    }
    for hop in old_hops {
      if !new_hops.contains(hop) {
        self.detach_dir_hop(hop.clone(), logical);
      }
    }
    true
  }

  fn suppress_masked_removals(&mut self, added_missing: &[LogicalPath]) {
    if added_missing.is_empty()
      || !self
        .attach_events
        .iter()
        .any(|ev| ev.kind == FsEventKind::Remove)
    {
      return;
    }
    let missing_norm: InternedPathSet = added_missing
      .iter()
      .map(LogicalPath::normalized_dir)
      .collect();
    let logical = self.state.lock_logical();
    self.attach_events.retain(|ev| {
      ev.kind != FsEventKind::Remove
        || (!logical.contains_entry(LogicalEntryKind::Missing, &ev.dep)
          && !missing_norm.contains(&ev.dep.normalized_dir()))
    });
  }

  async fn prune_removed(&mut self, defer_dir_prune: bool) -> Vec<InternedPath> {
    let mut deferred_prune = Vec::new();
    for target in std::mem::take(&mut self.prune_candidates.directories) {
      if let Some(norm) = self
        .state
        .manager
        .prune_directory(&target, defer_dir_prune)
        .await
      {
        deferred_prune.push(norm);
      }
    }
    for target in std::mem::take(&mut self.prune_candidates.files) {
      self
        .state
        .manager
        .prune_file_record(&target, WatcherSubKind::File);
    }
    for target in std::mem::take(&mut self.prune_candidates.missing) {
      self
        .state
        .manager
        .prune_file_record(&target, WatcherSubKind::Missing);
    }
    deferred_prune
  }
}
