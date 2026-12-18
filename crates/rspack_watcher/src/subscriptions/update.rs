use std::{io::ErrorKind, sync::Arc};

use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathSet, Utf8Component, Utf8PathBuf as PathBuf,
};

use super::{
  AttachEvent, LogicalEntryKind, LogicalSub, Resolution, ResolvedTargets, StoredLogical,
  SubscriptionDelta, SubscriptionState,
};
use crate::{
  FsEvent, FsEventKind,
  graph::{ExternalEntryKind, SubId},
  link_resolver::LinkResolver,
  paths::{LogicalPath, TargetPath, TargetPathSet, TargetRef, normalize_dir_path, os_dir_path},
  time::probe_directory,
};

/// Physical targets whose subscriptions were removed during the current batch,
/// deferred until additions finish so overlapping add/remove pairs keep their state.
#[derive(Default)]
struct PruneCandidates {
  files: TargetPathSet,
  dir_hops: TargetPathSet,
  directories: TargetPathSet,
  missing: TargetPathSet,
  missing_dirs: TargetPathSet,
}

impl PruneCandidates {
  fn entry_set_mut(&mut self, kind: ExternalEntryKind) -> &mut TargetPathSet {
    match kind {
      ExternalEntryKind::File | ExternalEntryKind::FileHop => &mut self.files,
      ExternalEntryKind::DirHop => &mut self.dir_hops,
      ExternalEntryKind::Missing => &mut self.missing,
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

impl SubscriptionState {
  pub(crate) async fn refresh_file_link(
    &self,
    path: &InternedPath,
    is_symlink: bool,
  ) -> Option<SubscriptionDelta> {
    let files = self.manager.file_link_subscribers(path);
    let mut batch = UpdateBatch::new(self, rspack_util::time::current_time());
    let mut changed = false;
    let mut dangling_links = Vec::new();
    for logical in files {
      let Some(old) = self.lock_logical().files.get(&logical).cloned() else {
        continue;
      };
      // A delayed create for the final file cannot change its own resolution.
      if !is_symlink
        && old
          .resolution
          .target(&logical)
          .is_some_and(|target| target.as_interned() == path)
      {
        continue;
      }
      let Some((new, target_state)) = batch.resolve_file_link(&logical, &old.resolution).await
      else {
        continue;
      };
      if !changed {
        self.reset();
        changed = true;
      }
      let mut new_subs = LogicalSub::default();

      if let Some(target) = new.target(&logical) {
        if let Some((old_target, old_sub)) = old
          .subs
          .target_sub
          .as_ref()
          .filter(|(t, _)| t.as_ref() == target)
        {
          new_subs.target_sub = Some((old_target.clone(), *old_sub));
        } else if let Some((sub_id, _)) =
          batch.attach_entry_target(target, ExternalEntryKind::File, &logical, batch.start_ms)
        {
          new_subs.target_sub = Some((target.to_owned(), sub_id));
          if matches!(target_state, FileLinkTarget::Missing) {
            dangling_links.push((target.to_owned(), logical.clone()));
          }
        }
      }

      for hop in new.hops() {
        if let Some((_, old_sub)) = old.subs.hop_subs.iter().find(|(t, _)| t == hop) {
          new_subs.hop_subs.push((hop.clone(), *old_sub));
        } else if let Some((sub_id, _)) = batch.attach_entry_target(
          hop.as_ref(),
          ExternalEntryKind::FileHop,
          &logical,
          batch.start_ms,
        ) {
          new_subs.hop_subs.push((hop.clone(), sub_id));
        }
      }

      if let Some((old_target, old_sub)) = old.subs.target_sub
        && new.target(&logical) != Some(old_target.as_ref())
      {
        if old_target.as_interned() == path
          && matches!(target_state, FileLinkTarget::Present)
          && new.target(&logical).is_some()
        {
          batch.attach_events.push(AttachEvent {
            dep: logical.clone(),
            raw: FsEvent::new(logical.as_interned().clone(), FsEventKind::Change),
          });
        }
        batch.detach_entry_sub(ExternalEntryKind::File, old_target, old_sub);
      }

      for (old_hop, old_sub) in old.subs.hop_subs {
        if !new.hops().contains(&old_hop) {
          if old_hop.as_interned() == path
            && matches!(target_state, FileLinkTarget::Present)
            && new.target(&logical).is_some()
          {
            batch.attach_events.push(AttachEvent {
              dep: logical.clone(),
              raw: FsEvent::new(logical.as_interned().clone(), FsEventKind::Change),
            });
          }
          batch.detach_entry_sub(ExternalEntryKind::FileHop, old_hop, old_sub);
        }
      }

      self.lock_logical().files.insert(
        logical,
        StoredLogical {
          resolution: new,
          subs: new_subs,
        },
      );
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

  fn detach_entry_sub(&mut self, kind: ExternalEntryKind, target: TargetPath, sub_id: SubId) {
    self
      .state
      .watcher_tracker(kind)
      .remove_target(target.as_ref());
    self.state.manager.detach_sub_deferred(sub_id);
    self.prune_candidates.entry_set_mut(kind).insert(target);
  }

  fn detach_directory_sub(&mut self, target: TargetPath, sub_id: SubId) {
    self.state.directories.remove_target(target.as_ref());
    self.state.manager.detach_sub_deferred(sub_id);
    self.prune_candidates.directories.insert(target);
  }

  fn detach_missing_dir_sub(&mut self, target: TargetPath, sub_id: SubId) {
    self.state.manager.detach_sub_deferred(sub_id);
    self.prune_candidates.missing_dirs.insert(target);
  }

  fn remove_entry(&mut self, kind: LogicalEntryKind, logical_path: &LogicalPath) {
    let Some(stored) = self.state.lock_logical().remove_entry(kind, logical_path) else {
      return;
    };
    let target_kind = match kind {
      LogicalEntryKind::File => ExternalEntryKind::File,
      LogicalEntryKind::Missing => ExternalEntryKind::Missing,
    };
    let hop_kind = match kind {
      LogicalEntryKind::File => ExternalEntryKind::FileHop,
      LogicalEntryKind::Missing => ExternalEntryKind::Missing,
    };
    if let Some((target, sub_id)) = stored.subs.target_sub {
      self.detach_entry_sub(target_kind, target, sub_id);
    }
    for (hop, sub_id) in stored.subs.hop_subs {
      self.detach_entry_sub(hop_kind, hop, sub_id);
    }
    if let Some((dir_target, sub_id)) = stored.subs.missing_dir_sub {
      self.detach_missing_dir_sub(dir_target, sub_id);
    }
  }

  fn remove_directory(&mut self, logical_path: &LogicalPath) {
    let Some(stored) = self.state.lock_logical().remove_directory(logical_path) else {
      return;
    };
    if let Some((target, sub_id)) = stored.subs.target_sub {
      self.detach_directory_sub(target, sub_id);
    }
    for (hop, sub_id) in stored.subs.hop_subs {
      self.detach_entry_sub(ExternalEntryKind::DirHop, hop, sub_id);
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
    sub_kind: ExternalEntryKind,
    logical_path: &LogicalPath,
    start_ms: u64,
  ) -> Option<(SubId, Option<FsEventKind>)> {
    self.state.watcher_tracker(sub_kind).add_target(target);
    let outcome = self
      .state
      .manager
      .attach_file(target, sub_kind, logical_path, start_ms)?;
    if outcome.needs_initial_scan {
      self.queue_scan_dir(outcome.dir);
    }
    Some((outcome.sub_id, outcome.event_kind))
  }

  async fn add_entries(
    &mut self,
    paths: Vec<InternedPath>,
    kind: LogicalEntryKind,
  ) -> Vec<LogicalPath> {
    let target_kind = match kind {
      LogicalEntryKind::File => ExternalEntryKind::File,
      LogicalEntryKind::Missing => ExternalEntryKind::Missing,
    };
    let hop_kind = match kind {
      LogicalEntryKind::File => ExternalEntryKind::FileHop,
      LogicalEntryKind::Missing => ExternalEntryKind::Missing,
    };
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
      if self
        .state
        .lock_logical()
        .contains_entry(kind, &logical_path)
      {
        continue;
      }

      let mut subs = LogicalSub::default();
      let mut deduper = LogicalEventDeduper::default();
      if let Some(target) = resolution.target(&logical_path) {
        if matches!(kind, LogicalEntryKind::Missing)
          && probe_directory(os_dir_path(target.as_interned()).as_ref()).0
        {
          let sub_id = self
            .state
            .manager
            .attach_missing_dir(target, &logical_path, self.start_ms);
          subs.missing_dir_sub = Some((target.normalized_dir(), sub_id));
        }
        if let Some((sub_id, ev_kind)) =
          self.attach_entry_target(target, target_kind, &logical_path, self.start_ms)
        {
          subs.target_sub = Some((target.to_owned(), sub_id));
          if let Some(ev_kind) = ev_kind {
            deduper.push_self(&mut self.attach_events, &logical_path, ev_kind);
          }
        }
      }
      for hop in resolution.hops() {
        if let Some((sub_id, ev_kind)) =
          self.attach_entry_target(hop.as_ref(), hop_kind, &logical_path, self.start_ms)
        {
          subs.hop_subs.push((hop.clone(), sub_id));
          if let Some(ev_kind) = ev_kind {
            deduper.push_self(&mut self.attach_events, &logical_path, ev_kind);
          }
        }
      }

      self.state.lock_logical().insert_entry(
        kind,
        logical_path.clone(),
        StoredLogical { resolution, subs },
      );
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
      if self.state.lock_logical().contains_directory(&logical_path) {
        continue;
      }
      let subs = self.attach_directory_resolution(&logical_path, &resolution, self.start_ms);
      self
        .state
        .lock_logical()
        .insert_directory(logical_path.clone(), StoredLogical { resolution, subs });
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
  ) -> SubId {
    self.state.directories.add_target(target);
    let outcome = self
      .state
      .manager
      .attach_directory(target, logical_path, start_ms);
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
      let (sub_dirs_to_scan, sub_events) = self.state.manager.attach_existing_nested_subdirs(
        &outcome.norm,
        outcome.nested_subdirs,
        start_ms,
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
    outcome.sub_id
  }

  fn attach_directory_resolution(
    &mut self,
    logical_path: &LogicalPath,
    res: &Resolution,
    start_ms: u64,
  ) -> LogicalSub {
    let mut subs = LogicalSub::default();
    let mut deduper = LogicalEventDeduper::default();
    if let Some(target) = res.target(logical_path) {
      let sub_id = self.attach_directory_target(logical_path, target, start_ms, &mut deduper);
      subs.target_sub = Some((target.to_owned(), sub_id));
    }
    for hop in res.hops() {
      if let Some((sub_id, ev_kind)) = self.attach_entry_target(
        hop.as_ref(),
        ExternalEntryKind::DirHop,
        logical_path,
        start_ms,
      ) {
        subs.hop_subs.push((hop.clone(), sub_id));
        if let Some(ev_kind) = ev_kind {
          deduper.push_self(&mut self.attach_events, logical_path, ev_kind);
        }
      }
    }
    subs
  }

  fn suppress_masked_removals(&mut self, added_missing: &[LogicalPath]) {
    if added_missing.is_empty()
      || !self
        .attach_events
        .iter()
        .any(|ev| ev.raw.kind == FsEventKind::Remove)
    {
      return;
    }
    let missing_norm: InternedPathSet = added_missing
      .iter()
      .map(LogicalPath::normalized_dir)
      .collect();
    let logical = self.state.lock_logical();
    self.attach_events.retain(|ev| {
      ev.raw.kind != FsEventKind::Remove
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
        .prune_file_record(&target, ExternalEntryKind::File);
    }
    for target in std::mem::take(&mut self.prune_candidates.dir_hops) {
      self
        .state
        .manager
        .prune_file_record(&target, ExternalEntryKind::DirHop);
    }
    for target in std::mem::take(&mut self.prune_candidates.missing) {
      self
        .state
        .manager
        .prune_file_record(&target, ExternalEntryKind::Missing);
    }
    for target in std::mem::take(&mut self.prune_candidates.missing_dirs) {
      self.state.manager.prune_missing_dir(&target);
    }
    deferred_prune
  }
}
