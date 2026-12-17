use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathSet, Utf8Component, Utf8PathBuf as PathBuf,
};

use super::{
  AttachEvent, LogicalEntryKind, Resolution, ResolvedTargets, SubscriptionDelta, SubscriptionState,
};
use crate::{
  FsEventKind,
  directory_watcher::WatcherSubKind,
  link_resolver::LinkResolver,
  paths::{LogicalPath, TargetPath, TargetPathSet, TargetRef},
  watcher_manager::normalize_dir_path,
};

/// Physical targets whose subscriptions were removed during the current batch,
/// deferred until additions finish so overlapping add/remove pairs keep their state.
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

enum FileLinkTarget {
  Present,
  Missing,
  Unreachable,
}

impl FileLinkTarget {
  fn classify(logical: &LogicalPath, resolved: &[InternedPath]) -> Option<Self> {
    let link = logical.as_path();
    let error = match link.metadata() {
      Ok(meta) => return meta.is_file().then_some(Self::Present),
      Err(err) => err.kind(),
    };
    let (target, hops) = resolved.split_first()?;
    if hops.is_empty() {
      // The last symlink can become a real directory before its files are generated.
      return (error == ErrorKind::NotFound && target == logical.as_interned())
        .then_some(Self::Missing);
    }
    match error {
      ErrorKind::NotADirectory => return Some(Self::Unreachable),
      ErrorKind::NotFound => {}
      _ => return None,
    }
    if cfg!(unix)
      && let Ok(raw) = link.read_link_utf8()
      && matches!(raw.as_str().rsplit('/').next(), Some("" | "." | ".."))
    {
      return Some(Self::Unreachable);
    }
    Some(if unreachable_parent(hops).ok()?.is_some() {
      Self::Unreachable
    } else {
      Self::Missing
    })
  }
}

// A missing suffix can be watched, but normalization can also erase an unreachable `missing/..`.
fn unreachable_parent(hops: &[InternedPath]) -> std::io::Result<Option<InternedPath>> {
  for hop in hops {
    let raw = hop.read_link_utf8()?;
    let parent = hop.parent().expect("symlink has a parent");
    let Some(prefix) = raw.ancestors().find(|prefix| {
      matches!(
        prefix.components().next_back(),
        Some(Utf8Component::ParentDir)
      )
    }) else {
      continue;
    };
    // For build/tmp/../../A, the creation event will name build/tmp.
    let traversal = parent.join(prefix);
    if let Some(blocked) = traversal.ancestors().take_while(|p| !p.is_dir()).last() {
      let existing = blocked.parent().ok_or(ErrorKind::InvalidInput)?;
      let name = blocked.file_name().ok_or(ErrorKind::InvalidInput)?;
      return Ok(Some(InternedPath::from(
        existing.canonicalize_utf8()?.join(name),
      )));
    }
  }
  Ok(None)
}

impl SubscriptionState {
  pub(crate) async fn refresh_link(
    &self,
    path: &InternedPath,
    is_symlink: bool,
  ) -> Option<SubscriptionDelta> {
    let (files, directories) = self.manager.link_subscribers(path, is_symlink);
    let mut batch = UpdateBatch::new(self, rspack_util::time::current_time());
    let mut dangling_links = Vec::new();
    let mut changed = batch
      .refresh_directory_links(directories, &mut dangling_links)
      .await;
    for logical in files {
      let Some(old) = self.lock_logical().files.get(&logical).cloned() else {
        continue;
      };
      // A delayed create for the final file cannot change its own resolution.
      if !is_symlink
        && old
          .target(&logical)
          .is_some_and(|target| target.as_interned() == path)
      {
        continue;
      }
      let Some((new, target_state)) = batch.resolve_file_link(&logical, &old).await else {
        continue;
      };
      if !changed {
        self.reset();
        changed = true;
      }
      new.for_each_target(&logical, |target| {
        if old.contains_target(&logical, target) {
          return;
        }
        batch.attach_entry_target(target, WatcherSubKind::File, &logical, batch.start_ms);
        if matches!(target_state, FileLinkTarget::Missing) && new.target(&logical) == Some(target) {
          dangling_links.push((target.to_owned(), logical.clone()));
        }
      });
      old.for_each_target(&logical, |target| {
        if !new.contains_target(&logical, target) {
          // A restored directory drops out of the reverse index before event delivery.
          if target.as_interned() == path
            && matches!(target_state, FileLinkTarget::Present)
            && new.target(&logical).is_some()
          {
            batch.attach_events.push(AttachEvent {
              dep: logical.clone(),
              raw: logical.as_interned().clone(),
              kind: FsEventKind::Change,
            });
          }
          batch.detach_entry_target(LogicalEntryKind::File, target.to_owned(), &logical);
        }
      });
      self.lock_logical().files.insert(logical, new);
    }
    if !changed {
      return None;
    }
    batch.prune_removed(false).await;
    Some(SubscriptionDelta {
      dirs_to_scan: batch.dirs_to_scan,
      dangling_links,
      attach_events: batch.attach_events,
      ..Default::default()
    })
  }
}

impl<'a> UpdateBatch<'a> {
  async fn refresh_directory_links(
    &mut self,
    directories: impl IntoIterator<Item = LogicalPath>,
    dangling_links: &mut Vec<(TargetPath, LogicalPath)>,
  ) -> bool {
    let mut updates = Vec::new();
    for logical in directories {
      let Some(old) = self.state.lock_logical().directories.get(&logical).cloned() else {
        continue;
      };
      if !old.hops().iter().any(|hop| hop.same_spelling_as(&logical)) {
        continue;
      }
      let Some((new, blocked)) = self.resolve_directory_link(&logical).await else {
        continue;
      };
      if new.hops() != old.hops() || new.target(&logical) != old.target(&logical) {
        updates.push((logical, new, blocked));
      }
    }
    if updates.is_empty() {
      return false;
    }

    self.state.reset();
    for (logical, new, blocked) in updates {
      self.remove_directory(&logical);
      self.attach_directory_resolution(&logical, &new, self.start_ms);
      // The initial scan can report a missing hop as well as a missing target.
      if let Some(blocked) = blocked {
        dangling_links.push((blocked, logical.clone()));
      } else if let Some(target) = new.target(&logical)
        && self.state.manager.absent_dws.contains(target.as_interned())
      {
        dangling_links.push((target.to_owned(), logical.clone()));
      }
      self.state.lock_logical().directories.insert(logical, new);
    }
    // The live event already reports the link change, even when its target is absent.
    self
      .attach_events
      .retain(|event| event.raw != *event.dep.as_interned());
    true
  }

  async fn resolve_directory_link(
    &mut self,
    logical: &LogicalPath,
  ) -> Option<(Resolution, Option<TargetPath>)> {
    let resolved = self.resolver.as_mut()?.resolve(logical.as_interned());
    let (_, hops) = resolved.split_first()?;
    // An intermediate hop can become a real directory. The subscribed link must still exist.
    if !hops.contains(logical.as_interned()) {
      return None;
    }
    if !logical.as_path().is_dir()
      && let Some(blocked) = unreachable_parent(hops).ok()?
    {
      // Watch the missing component of `build/../A` until traversal is possible.
      let mut pending = resolved.to_vec();
      if !hops.contains(&blocked) {
        pending.push(blocked.clone());
      }
      let new = self.filter_targets(logical, true, &pending, false).await;
      let blocked = new
        .hops()
        .iter()
        .find(|hop| hop.as_interned() == &blocked)
        .cloned();
      return Some((new, blocked));
    }
    Some((
      self.filter_targets(logical, true, &resolved, true).await,
      None,
    ))
  }

  async fn resolve_file_link(
    &mut self,
    logical: &LogicalPath,
    old: &Resolution,
  ) -> Option<(Resolution, FileLinkTarget)> {
    let resolved = self.resolver.as_mut()?.resolve(logical.as_interned());
    let target_state = FileLinkTarget::classify(logical, &resolved)?;
    let include_target = !matches!(target_state, FileLinkTarget::Unreachable);
    let new = self
      .filter_targets(logical, false, &resolved, include_target)
      .await;
    if new.hops() == old.hops() && new.target(logical) == old.target(logical) {
      return None;
    }
    Some((new, target_state))
  }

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
      dangling_links: Vec::new(),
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
    res.for_each_target(logical_path, |target| {
      self.detach_entry_target(kind, target.to_owned(), logical_path);
    });
  }

  fn remove_directory(&mut self, logical_path: &LogicalPath) {
    let Some(res) = self.state.lock_logical().remove_directory(logical_path) else {
      return;
    };
    if let Some(target) = res.target(logical_path) {
      self.detach_directory_target(target.to_owned(), logical_path);
    }
    for hop in res.hops() {
      self.detach_dir_hop(hop.clone(), logical_path);
    }
  }

  async fn resolve_targets(
    &mut self,
    logical_path: &LogicalPath,
    is_directory: bool,
  ) -> Resolution {
    let Some(resolver) = self.resolver.as_mut() else {
      return Resolution::Direct;
    };
    let resolved = resolver.resolve(logical_path.as_interned());
    self
      .filter_targets(logical_path, is_directory, &resolved, true)
      .await
  }

  async fn filter_targets(
    &self,
    logical_path: &LogicalPath,
    is_directory: bool,
    resolved: &[InternedPath],
    include_target: bool,
  ) -> Resolution {
    if resolved.len() == 1 && &resolved[0] == logical_path.as_interned() {
      return Resolution::Direct;
    }
    let accepted_logical = if is_directory {
      &logical_path.normalized_dir()
    } else {
      logical_path.as_interned()
    };
    let mut target = None;
    let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
    for (idx, inner) in resolved.iter().enumerate() {
      if idx == 0 && !include_target {
        continue;
      }
      let accepted =
        inner == accepted_logical || !self.state.manager.is_ignored_path(inner.as_ref()).await;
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
      Resolution::Direct
    } else {
      Resolution::Resolved(Arc::new(ResolvedTargets { target, hops }))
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
      let resolution = self.resolve_targets(&logical_path, false).await;
      if !self
        .state
        .lock_logical()
        .insert_entry(kind, logical_path.clone(), resolution.clone())
      {
        continue;
      }
      let mut deduper = LogicalEventDeduper::default();
      resolution.for_each_target(&logical_path, |target| {
        if let Some(ev_kind) =
          self.attach_entry_target(target, watcher_kind, &logical_path, self.start_ms)
        {
          deduper.push_self(&mut self.attach_events, &logical_path, ev_kind);
        }
      });
      if cfg!(feature = "testing") || matches!(kind, LogicalEntryKind::Missing) {
        added.push(logical_path);
      }
    }
    added
  }

  async fn add_directories(&mut self, paths: Vec<LogicalPath>) -> Vec<LogicalPath> {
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
      let resolution = self.resolve_targets(&logical_path, true).await;
      if !self
        .state
        .lock_logical()
        .insert_directory(logical_path.clone(), resolution.clone())
      {
        continue;
      }
      self.attach_directory_resolution(&logical_path, &resolution, self.start_ms);
      if cfg!(feature = "testing") {
        added.push(logical_path);
      }
    }
    added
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
    res: &Resolution,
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
