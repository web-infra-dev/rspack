use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathSet, Utf8Component, Utf8PathBuf as PathBuf,
};

use super::{
  AttachEvent, AttachSource, LogicalEntryKind, Resolution, ResolvedTargets, SubscriptionDelta,
  SubscriptionState,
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
  fn push_self(
    &mut self,
    events: &mut Vec<AttachEvent>,
    dep: &LogicalPath,
    source: AttachSource,
    kind: FsEventKind,
  ) {
    let slot = match kind {
      FsEventKind::Remove => &mut self.emitted_remove,
      FsEventKind::Change | FsEventKind::Create => &mut self.emitted_change,
    };
    if !*slot {
      *slot = true;
      events.push(AttachEvent {
        source,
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
    // A missing suffix can be watched, but normalization can also erase an unreachable `missing/..`.
    for hop in hops {
      let raw = hop.read_link_utf8().ok()?;
      let parent = hop.parent()?;
      if raw.ancestors().any(|prefix| {
        matches!(
          prefix.components().next_back(),
          Some(Utf8Component::ParentDir)
        ) && !parent.join(prefix).is_dir()
      }) {
        return Some(Self::Unreachable);
      }
    }
    Some(Self::Missing)
  }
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
    mut pending: Option<SubscriptionDelta>,
  ) -> SubscriptionDelta {
    let added_dir_candidates = self.absolutize_all(directories.0);
    let mut defer_dir_prune = !added_dir_candidates.is_empty();

    self.apply_removals(files.1, directories.1, missing.1);
    if self.resolver.is_some() {
      defer_dir_prune |= self.refresh_changed().await;
    }

    // Validate before additions so removing and re-adding the same path starts a fresh watch.
    if let Some(previous) = &mut pending
      && !previous.attach_events.is_empty()
    {
      let logical = self.state.lock_logical();
      previous
        .attach_events
        .retain(|event| event.still_attached(&logical));
      previous.attach_events.append(&mut self.attach_events);
      self.attach_events = std::mem::take(&mut previous.attach_events);
    }

    let _added_files = self.add_entries(files.0, LogicalEntryKind::File).await;
    let _added_directories = self.add_directories(added_dir_candidates).await;
    let added_missing = self.add_entries(missing.0, LogicalEntryKind::Missing).await;

    let mut deferred_prune = self.prune_removed(defer_dir_prune).await;
    if let Some(pending) = pending {
      deferred_prune.extend(pending.deferred_prune);
      for dir in pending.dirs_to_scan {
        if self
          .state
          .manager
          .get(&dir)
          .is_some_and(|dw| dw.scan().needs_initial_scan())
        {
          self.queue_scan_dir(dir);
        }
      }
    }
    self.suppress_masked_removals(&added_missing);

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
  ) -> Option<FsEventKind> {
    self.state.watcher_tracker(sub_kind).add_target(target);
    let link_content = self
      .resolver
      .as_ref()
      .and_then(|resolver| resolver.link_content(target.as_interned()));
    let outcome = self.state.manager.attach_file(
      target,
      sub_kind,
      logical_path,
      self.start_ms,
      link_content,
    )?;
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.dir);
    }
    outcome.event.map(|(_, ev_kind)| ev_kind)
  }

  async fn refresh_changed(&mut self) -> bool {
    let changed = self.state.manager.take_pending_rechecks();
    let mut attached_directory = false;
    for key in changed {
      let path = LogicalPath::new(key);
      // Release the logical lock before awaiting ignored callbacks.
      let (file, missing, directory) = {
        let state = self.state.lock_logical();
        (
          state.files.get(&path).cloned(),
          state.missing.get(&path).cloned(),
          state.directories.get(&path).cloned(),
        )
      };
      if let Some(old) = file {
        self.refresh_entry(LogicalEntryKind::File, &path, old).await;
      }
      if let Some(old) = missing {
        self
          .refresh_entry(LogicalEntryKind::Missing, &path, old)
          .await;
      }
      if let Some(old) = directory {
        attached_directory |= self.refresh_directory(path, old).await;
      }
    }
    attached_directory
  }

  async fn refresh_entry(&mut self, kind: LogicalEntryKind, path: &LogicalPath, old: Resolution) {
    let new = match kind {
      LogicalEntryKind::File => {
        let resolved = self
          .resolver
          .as_mut()
          .expect("following symlinks")
          .resolve(path.as_interned());
        if matches!(old, Resolution::Direct)
          && resolved.as_ref() == std::slice::from_ref(path.as_interned())
        {
          return;
        }
        let Some(state) = FileLinkTarget::classify(path, &resolved) else {
          return;
        };
        self
          .filter_targets(
            path,
            false,
            &resolved,
            !matches!(state, FileLinkTarget::Unreachable),
          )
          .await
      }
      LogicalEntryKind::Missing => self.resolve_targets(path, false).await,
    };
    if new == old {
      return;
    }
    self.attach_entry_resolution(kind, path, &new, Some(&old));
    old.for_each_target(path, |target| {
      if !new.contains_target(path, target) {
        self.detach_entry_target(kind, target.to_owned(), path);
      }
    });
    self
      .state
      .lock_logical()
      .entry_map_mut(kind)
      .insert(path.clone(), new);
  }

  async fn refresh_directory(&mut self, path: LogicalPath, old: Resolution) -> bool {
    let new = self.resolve_targets(&path, true).await;
    if new == old {
      return false;
    }
    let attached_target = new.target(&path).is_some() && new.target(&path) != old.target(&path);
    self.attach_directory_resolution(&path, &new, Some(&old));
    if let Some(target) = old.target(&path)
      && Some(target) != new.target(&path)
    {
      self.detach_directory_target(target.to_owned(), &path);
    }
    for hop in old.hops() {
      if !new.hops().contains(hop) {
        self.detach_dir_hop(hop.clone(), &path);
      }
    }
    self.state.lock_logical().directories.insert(path, new);
    attached_target
  }

  fn attach_entry_resolution(
    &mut self,
    kind: LogicalEntryKind,
    path: &LogicalPath,
    resolution: &Resolution,
    old: Option<&Resolution>,
  ) {
    let mut deduper = LogicalEventDeduper::default();
    resolution.for_each_target(path, |target| {
      if old.is_some_and(|old| old.contains_target(path, target)) {
        return;
      }
      if let Some(ev_kind) = self.attach_entry_target(target, kind.as_watcher_kind(), path) {
        deduper.push_self(
          &mut self.attach_events,
          path,
          AttachSource::Entry(kind, target.to_owned()),
          ev_kind,
        );
      }
    });
  }

  async fn add_entries(
    &mut self,
    paths: Vec<InternedPath>,
    kind: LogicalEntryKind,
  ) -> Vec<LogicalPath> {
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
      self.attach_entry_resolution(kind, &logical_path, &resolution, None);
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
      self.attach_directory_resolution(&logical_path, &resolution, None);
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
    deduper: &mut LogicalEventDeduper,
  ) {
    self.state.directories.add_target(target);
    let outcome = self
      .state
      .manager
      .attach_directory(target, logical_path, self.start_ms);
    for (ev_path, ev_kind) in outcome.events {
      if ev_kind == FsEventKind::Remove && normalize_dir_path(&ev_path) == outcome.norm {
        deduper.push_self(
          &mut self.attach_events,
          logical_path,
          AttachSource::Directory(target.to_owned()),
          FsEventKind::Remove,
        );
      } else {
        if ev_path == *logical_path.as_interned() && ev_kind != FsEventKind::Remove {
          deduper.mark_change();
        }
        self.attach_events.push(AttachEvent {
          source: AttachSource::Directory(target.to_owned()),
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
          source: AttachSource::Directory(target.to_owned()),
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
    old: Option<&Resolution>,
  ) {
    let mut deduper = LogicalEventDeduper::default();
    if let Some(target) = res.target(logical_path)
      && Some(target) != old.and_then(|res| res.target(logical_path))
    {
      self.attach_directory_target(logical_path, target, &mut deduper);
    }
    for hop in res.hops() {
      if old.is_some_and(|old| old.hops().contains(hop)) {
        continue;
      }
      if let Some(ev_kind) =
        self.attach_entry_target(hop.as_ref(), WatcherSubKind::DirectoryHop, logical_path)
      {
        deduper.push_self(
          &mut self.attach_events,
          logical_path,
          AttachSource::DirectoryHop(hop.clone()),
          ev_kind,
        );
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
