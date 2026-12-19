use std::{sync::Arc, time::SystemTime};

use rspack_paths::{AssertUtf8, InternedPath, InternedPathSet, Utf8PathBuf as PathBuf};

use super::{
  AttachEvent, LogicalEntryKind, Resolution, ResolvedTargets, SubscriptionDelta, SubscriptionState,
};
use crate::{
  FsEvent, FsEventKind,
  directory_watcher::WatcherSubKind,
  ignored::IgnoredMatcher,
  link_resolver::LinkResolver,
  paths::{LogicalPath, TargetPath, TargetPathSet, TargetRef, normalize_dir_path, os_dir_path},
  time::probe_directory,
  watcher_manager::PruneDirStep,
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
        raw: FsEvent::new(dep.as_interned().clone(), kind),
      });
    }
  }

  fn mark_change(&mut self) {
    self.emitted_change = true;
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchItemKind {
  File,
  Directory,
  Missing,
}

pub(crate) struct PendingResolveItems {
  pub(crate) files: Vec<LogicalPath>,
  pub(crate) directories: Vec<LogicalPath>,
  pub(crate) missing: Vec<LogicalPath>,
}

impl PendingResolveItems {
  pub(crate) fn is_empty(&self) -> bool {
    self.files.is_empty() && self.directories.is_empty() && self.missing.is_empty()
  }
}

pub(crate) struct ResolvedWatchItem {
  pub(crate) kind: WatchItemKind,
  pub(crate) logical: LogicalPath,
  pub(crate) resolution: Resolution,
  pub(crate) dir_probe: Option<(bool, bool, Option<SystemTime>)>,
}

pub(super) async fn filter_targets(
  ignored: &IgnoredMatcher,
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
    let accepted = inner == accepted_logical || !ignored.is_ignored(inner.as_str()).await;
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

pub(crate) async fn resolve_watch_item(
  kind: WatchItemKind,
  logical: LogicalPath,
  follow_symlinks: bool,
  ignored: &IgnoredMatcher,
  resolver: &mut Option<LinkResolver>,
) -> Option<ResolvedWatchItem> {
  if !ignored.is_none() && ignored.is_ignored(logical.as_str()).await {
    return None;
  }
  let is_dir = kind == WatchItemKind::Directory;
  let resolution = if follow_symlinks {
    let mut owned_resolver = resolver.take().unwrap_or_default();
    let logical_arg = logical.as_interned().clone();
    let Ok((returned_resolver, resolved)) = tokio::task::spawn_blocking(move || {
      let resolved = owned_resolver.resolve(&logical_arg);
      (owned_resolver, resolved)
    })
    .await
    else {
      return None;
    };
    *resolver = Some(returned_resolver);
    filter_targets(ignored, &logical, is_dir, &resolved, true).await
  } else {
    Resolution::Direct
  };

  let dir_probe = if is_dir {
    resolution
      .target(&logical)
      .map(|target| target.normalized_dir().into_interned())
  } else {
    None
  };
  let dir_probe = match dir_probe {
    Some(norm_dir) => tokio::task::spawn_blocking(move || probe_directory(&os_dir_path(&norm_dir)))
      .await
      .ok(),
    None => None,
  };

  Some(ResolvedWatchItem {
    kind,
    logical,
    resolution,
    dir_probe,
  })
}

pub(crate) struct ActiveUpdateBatch {
  start_ms: u64,
  defer_dir_prune: bool,
  seen_scan_dirs: InternedPathSet,
  dirs_to_scan: Vec<InternedPath>,
  attach_events: Vec<AttachEvent>,
  prune_candidates: PruneCandidates,
  added_missing: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  added_files: Vec<LogicalPath>,
  #[cfg(feature = "testing")]
  added_directories: Vec<LogicalPath>,
}

impl ActiveUpdateBatch {
  pub(super) fn empty(start_ms: u64, defer_dir_prune: bool) -> Self {
    Self {
      start_ms,
      defer_dir_prune,
      seen_scan_dirs: InternedPathSet::default(),
      dirs_to_scan: Vec::new(),
      attach_events: Vec::new(),
      prune_candidates: PruneCandidates::default(),
      added_missing: Vec::new(),
      #[cfg(feature = "testing")]
      added_files: Vec::new(),
      #[cfg(feature = "testing")]
      added_directories: Vec::new(),
    }
  }

  pub(super) fn start_ms(&self) -> u64 {
    self.start_ms
  }

  pub(super) fn push_attach_event(&mut self, event: AttachEvent) {
    self.attach_events.push(event);
  }

  pub(super) fn prune_file_candidates(&mut self, state: &SubscriptionState) {
    for target in std::mem::take(&mut self.prune_candidates.files) {
      state
        .manager
        .prune_file_record(&target, WatcherSubKind::File);
    }
  }

  pub(super) fn into_file_link_delta(
    self,
    dangling_links: Vec<(TargetPath, LogicalPath)>,
  ) -> SubscriptionDelta {
    SubscriptionDelta {
      dirs_to_scan: self.dirs_to_scan,
      dangling_links,
      attach_events: self.attach_events,
      ..Default::default()
    }
  }

  pub(crate) fn begin(
    state: &SubscriptionState,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_ms: u64,
  ) -> (Self, PendingResolveItems) {
    state.reset();
    let mut base_dir = None;
    let added_dir_candidates: Vec<_> = directories
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .collect();
    let mut batch = Self::empty(start_ms, !added_dir_candidates.is_empty());

    for path in files.1 {
      let logical_path = absolutize(&mut base_dir, path);
      batch.remove_entry(state, LogicalEntryKind::File, &logical_path);
    }
    for path in missing.1 {
      let logical_path = absolutize(&mut base_dir, path);
      batch.remove_entry(state, LogicalEntryKind::Missing, &logical_path);
    }
    for path in directories.1 {
      let logical_path = absolutize(&mut base_dir, path);
      batch.remove_directory(state, &logical_path);
    }

    let logical = state.lock_logical();
    let pending_files = files
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .filter(|lp| !logical.contains_entry(LogicalEntryKind::File, lp))
      .collect();
    let pending_dirs = added_dir_candidates
      .into_iter()
      .filter(|lp| !logical.contains_directory(lp))
      .collect();
    let pending_missing = missing
      .0
      .into_iter()
      .map(|p| absolutize(&mut base_dir, p))
      .filter(|lp| !logical.contains_entry(LogicalEntryKind::Missing, lp))
      .collect();
    drop(logical);

    (
      batch,
      PendingResolveItems {
        files: pending_files,
        directories: pending_dirs,
        missing: pending_missing,
      },
    )
  }

  pub(crate) fn attach_resolved_item(
    &mut self,
    state: &SubscriptionState,
    item: ResolvedWatchItem,
  ) {
    match item.kind {
      WatchItemKind::File | WatchItemKind::Missing => {
        let entry_kind = if item.kind == WatchItemKind::File {
          LogicalEntryKind::File
        } else {
          LogicalEntryKind::Missing
        };
        if !state.lock_logical().insert_entry(
          entry_kind,
          item.logical.clone(),
          item.resolution.clone(),
        ) {
          return;
        }
        let watcher_kind = entry_kind.as_watcher_kind();
        let mut deduper = LogicalEventDeduper::default();
        item.resolution.for_each_target(&item.logical, |target| {
          if let Some(ev_kind) =
            self.attach_entry_target(state, target, watcher_kind, &item.logical, self.start_ms)
          {
            deduper.push_self(&mut self.attach_events, &item.logical, ev_kind);
          }
        });
        if entry_kind == LogicalEntryKind::Missing {
          self.added_missing.push(item.logical);
        } else {
          #[cfg(feature = "testing")]
          self.added_files.push(item.logical);
        }
      }
      WatchItemKind::Directory => {
        if !state
          .lock_logical()
          .insert_directory(item.logical.clone(), item.resolution.clone())
        {
          return;
        }
        self.attach_directory_resolution(
          state,
          &item.logical,
          &item.resolution,
          item.dir_probe.unwrap_or((false, false, None)),
        );
        #[cfg(feature = "testing")]
        self.added_directories.push(item.logical);
      }
    }
  }

  pub(crate) fn finish_before_demote(
    &mut self,
    state: &SubscriptionState,
  ) -> (
    Vec<crate::watcher_manager::DemoteCandidate>,
    Vec<InternedPath>,
  ) {
    self.suppress_masked_removals(state);
    let mut demotes = Vec::new();
    let mut deferred_prune = Vec::new();
    for target in std::mem::take(&mut self.prune_candidates.directories) {
      match state
        .manager
        .start_prune_directory(&target, self.defer_dir_prune)
      {
        PruneDirStep::Done(Some(norm)) => deferred_prune.push(norm),
        PruneDirStep::Done(None) => {}
        PruneDirStep::NeedsDemote(candidate) => demotes.push(candidate),
      }
    }
    for target in std::mem::take(&mut self.prune_candidates.files) {
      state
        .manager
        .prune_file_record(&target, WatcherSubKind::File);
    }
    for target in std::mem::take(&mut self.prune_candidates.missing) {
      state
        .manager
        .prune_file_record(&target, WatcherSubKind::Missing);
    }
    (demotes, deferred_prune)
  }

  pub(crate) fn into_delta(self, deferred_prune: Vec<InternedPath>) -> SubscriptionDelta {
    SubscriptionDelta {
      #[cfg(feature = "testing")]
      added_files: self.added_files,
      #[cfg(feature = "testing")]
      added_directories: self.added_directories,
      #[cfg(feature = "testing")]
      added_missing: self.added_missing,
      dirs_to_scan: self.dirs_to_scan,
      dangling_links: Vec::new(),
      attach_events: self.attach_events,
      deferred_prune,
    }
  }

  fn queue_scan_dir(&mut self, dir: InternedPath) {
    if self.seen_scan_dirs.insert(dir.clone()) {
      self.dirs_to_scan.push(dir);
    }
  }

  pub(super) fn detach_entry_target(
    &mut self,
    state: &SubscriptionState,
    kind: LogicalEntryKind,
    target: TargetPath,
    logical_path: &LogicalPath,
  ) {
    state.entry_tracker(kind).remove_target(target.as_ref());
    state
      .manager
      .remove_file_subscription(target.as_ref(), kind.as_watcher_kind(), logical_path);
    self.prune_candidates.entry_set_mut(kind).insert(target);
  }

  fn detach_directory_target(
    &mut self,
    state: &SubscriptionState,
    target: TargetPath,
    logical_path: &LogicalPath,
  ) {
    state.directories.remove_target(target.as_ref());
    state
      .manager
      .remove_directory_subscription(target.as_ref(), logical_path);
    self.prune_candidates.directories.insert(target);
  }

  fn detach_dir_hop(
    &mut self,
    state: &SubscriptionState,
    hop: TargetPath,
    logical_path: &LogicalPath,
  ) {
    state.files.remove_target(hop.as_ref());
    state.manager.remove_file_subscription(
      hop.as_ref(),
      WatcherSubKind::DirectoryHop,
      logical_path,
    );
    self.prune_candidates.files.insert(hop);
  }

  fn remove_entry(
    &mut self,
    state: &SubscriptionState,
    kind: LogicalEntryKind,
    logical_path: &LogicalPath,
  ) {
    let Some(res) = state.lock_logical().remove_entry(kind, logical_path) else {
      return;
    };
    res.for_each_target(logical_path, |target| {
      self.detach_entry_target(state, kind, target.to_owned(), logical_path);
    });
  }

  fn remove_directory(&mut self, state: &SubscriptionState, logical_path: &LogicalPath) {
    let Some(res) = state.lock_logical().remove_directory(logical_path) else {
      return;
    };
    if let Some(target) = res.target(logical_path) {
      self.detach_directory_target(state, target.to_owned(), logical_path);
    }
    for hop in res.hops() {
      self.detach_dir_hop(state, hop.clone(), logical_path);
    }
  }

  pub(super) fn attach_entry_target(
    &mut self,
    state: &SubscriptionState,
    target: TargetRef<'_>,
    sub_kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_ms: u64,
  ) -> Option<FsEventKind> {
    state.watcher_tracker(sub_kind).add_target(target);
    let outcome = state
      .manager
      .attach_file(target, sub_kind, logical_path, start_ms)?;
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.dir);
    }
    outcome.event_kind
  }

  fn attach_directory_target(
    &mut self,
    state: &SubscriptionState,
    logical_path: &LogicalPath,
    target: TargetRef<'_>,
    dir_probe: (bool, bool, Option<SystemTime>),
    deduper: &mut LogicalEventDeduper,
  ) {
    state.directories.add_target(target);
    let outcome =
      state
        .manager
        .attach_directory_with_probe(target, logical_path, self.start_ms, dir_probe);
    for raw in outcome.events {
      if raw.kind == FsEventKind::Remove && normalize_dir_path(&raw.path) == outcome.norm {
        deduper.push_self(&mut self.attach_events, logical_path, FsEventKind::Remove);
      } else {
        if raw.path == *logical_path.as_interned() && raw.kind != FsEventKind::Remove {
          deduper.mark_change();
        }
        self.attach_events.push(AttachEvent {
          dep: logical_path.clone(),
          raw,
        });
      }
    }
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.norm);
    } else if !outcome.nested_subdirs.is_empty() {
      let (sub_dirs_to_scan, sub_events) = state.manager.attach_existing_nested_subdirs(
        &outcome.norm,
        outcome.nested_subdirs,
        self.start_ms,
      );
      for raw in sub_events {
        self.attach_events.push(AttachEvent {
          dep: logical_path.clone(),
          raw,
        });
      }
      for sub in sub_dirs_to_scan {
        self.queue_scan_dir(sub);
      }
    }
  }

  fn attach_directory_resolution(
    &mut self,
    state: &SubscriptionState,
    logical_path: &LogicalPath,
    res: &Resolution,
    dir_probe: (bool, bool, Option<SystemTime>),
  ) {
    let mut deduper = LogicalEventDeduper::default();
    if let Some(target) = res.target(logical_path) {
      self.attach_directory_target(state, logical_path, target, dir_probe, &mut deduper);
    }
    for hop in res.hops() {
      if let Some(ev_kind) = self.attach_entry_target(
        state,
        hop.as_ref(),
        WatcherSubKind::DirectoryHop,
        logical_path,
        self.start_ms,
      ) {
        deduper.push_self(&mut self.attach_events, logical_path, ev_kind);
      }
    }
  }

  fn suppress_masked_removals(&mut self, state: &SubscriptionState) {
    if self.added_missing.is_empty()
      || !self
        .attach_events
        .iter()
        .any(|ev| ev.raw.kind == FsEventKind::Remove)
    {
      return;
    }
    let missing_norm: InternedPathSet = self
      .added_missing
      .iter()
      .map(LogicalPath::normalized_dir)
      .collect();
    let logical = state.lock_logical();
    self.attach_events.retain(|ev| {
      ev.raw.kind != FsEventKind::Remove
        || (!logical.contains_entry(LogicalEntryKind::Missing, &ev.dep)
          && !missing_norm.contains(&ev.dep.normalized_dir()))
    });
  }
}

fn absolutize(base_dir: &mut Option<PathBuf>, path: InternedPath) -> LogicalPath {
  if path.is_absolute() {
    return LogicalPath::new(path);
  }
  let dir = base_dir.get_or_insert_with(|| {
    std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
  });
  LogicalPath::new(InternedPath::from(dir.join(path.as_path())))
}

#[cfg(any(test, feature = "testing"))]
pub(super) struct UpdateBatch<'a> {
  state: &'a SubscriptionState,
  start_ms: u64,
}

#[cfg(any(test, feature = "testing"))]
impl<'a> UpdateBatch<'a> {
  pub(super) fn new(state: &'a SubscriptionState, start_ms: u64) -> Self {
    Self { state, start_ms }
  }

  pub(super) async fn apply(
    self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
  ) -> SubscriptionDelta {
    let (mut batch, pending) =
      ActiveUpdateBatch::begin(self.state, files, directories, missing, self.start_ms);
    let mut resolver = self
      .state
      .manager
      .follow_symlinks
      .then(LinkResolver::default);
    for (kind, list) in [
      (WatchItemKind::File, pending.files),
      (WatchItemKind::Directory, pending.directories),
      (WatchItemKind::Missing, pending.missing),
    ] {
      for logical in list {
        if let Some(item) = resolve_watch_item(
          kind,
          logical,
          self.state.manager.follow_symlinks,
          &self.state.manager.ignored,
          &mut resolver,
        )
        .await
        {
          batch.attach_resolved_item(self.state, item);
        }
      }
    }
    let (demotes, deferred_prune) = batch.finish_before_demote(self.state);
    for cand in demotes {
      let outcome = self.state.manager.probe_demote_candidate(cand).await;
      self.state.manager.finish_prune_directory(outcome);
    }
    batch.into_delta(deferred_prune)
  }
}
