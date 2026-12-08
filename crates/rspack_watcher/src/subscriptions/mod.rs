mod time_info;

use std::{
  ops::Deref,
  path::PathBuf,
  sync::{Arc, Mutex},
  time::SystemTime,
};

use dashmap::setref::multiple::RefMulti;
use rspack_error::Result;
use rspack_paths::{InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathSet};
use rspack_util::{fx_hash::FxHashMap, time::system_time_to_millis};
use time_info::collect_time_info_entries;

use crate::{
  FsEventKind, TimeInfoEntries,
  directory_watcher::WatcherSubKind,
  link_resolver::LinkResolver,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LogicalKind {
  File,
  Directory,
  Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct LogicalKey {
  pub(crate) kind: LogicalKind,
  pub(crate) path: InternedPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileTargetKind {
  File,
  Missing,
}

#[derive(Debug, Clone)]
enum ResolvedTarget {
  Directory(InternedPath),
  File(InternedPath),
  Missing(InternedPath),
}

#[derive(Debug, Default)]
pub(crate) struct SubscriptionTracker {
  pub(crate) all: InternedPathDashSet,
  pub(crate) added: InternedPathDashSet,
  pub(crate) removed: InternedPathDashSet,
  counts: InternedPathDashMap<usize>,
}

impl SubscriptionTracker {
  fn reset_deltas(&self) {
    self.added.clear();
    self.removed.clear();
  }

  fn add_target(&self, path: &InternedPath) -> bool {
    let became_one = {
      let mut count = self.counts.entry(path.clone()).or_insert(0);
      *count += 1;
      *count == 1
    };
    if became_one {
      self.all.insert(path.clone());
      if self.removed.remove(path).is_none() {
        self.added.insert(path.clone());
      }
    }
    became_one
  }

  fn remove_target(&self, path: &InternedPath) -> bool {
    let became_zero = match self.counts.entry(path.clone()) {
      dashmap::mapref::entry::Entry::Occupied(mut entry) => {
        if *entry.get() <= 1 {
          entry.remove();
          true
        } else {
          *entry.get_mut() -= 1;
          false
        }
      }
      dashmap::mapref::entry::Entry::Vacant(_) => false,
    };
    if became_zero {
      self.all.remove(path);
      if self.added.remove(path).is_none() {
        self.removed.insert(path.clone());
      }
    }
    became_zero
  }
}

pub(crate) struct AllSubscriptions<'a> {
  inner: Box<dyn Iterator<Item = RefMulti<'a, InternedPath>> + 'a>,
}

impl<'a> AllSubscriptions<'a> {
  fn new(
    files: &'a InternedPathDashSet,
    directories: &'a InternedPathDashSet,
    missing: &'a InternedPathDashSet,
  ) -> Self {
    let chain = files.iter().chain(directories.iter()).chain(missing.iter());
    Self {
      inner: Box::new(chain),
    }
  }
}

impl Iterator for AllSubscriptions<'_> {
  type Item = InternedPath;

  fn next(&mut self) -> Option<Self::Item> {
    self.inner.next().map(|v| v.deref().clone())
  }
}

/// Read-only view of watched targets consumed by `Analyzer::analyze`.
pub(crate) struct SubscriptionView<'a> {
  files: &'a SubscriptionTracker,
  directories: &'a SubscriptionTracker,
  missing: &'a SubscriptionTracker,
  #[cfg_attr(
    all(
      not(test),
      not(feature = "testing"),
      any(target_os = "macos", target_os = "windows")
    ),
    allow(dead_code)
  )]
  follow_symlinks: bool,
}

impl<'a> SubscriptionView<'a> {
  #[cfg_attr(
    all(
      not(test),
      not(feature = "testing"),
      any(target_os = "macos", target_os = "windows")
    ),
    allow(dead_code)
  )]
  pub fn follow_symlinks(&self) -> bool {
    self.follow_symlinks
  }

  pub fn files(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (&self.files.all, &self.files.added, &self.files.removed)
  }

  pub fn directories(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.directories.all,
      &self.directories.added,
      &self.directories.removed,
    )
  }

  pub fn missing(
    &self,
  ) -> (
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
    &'a InternedPathDashSet,
  ) {
    (
      &self.missing.all,
      &self.missing.added,
      &self.missing.removed,
    )
  }

  pub fn all(&self) -> impl Iterator<Item = InternedPath> + '_ {
    AllSubscriptions::new(&self.files.all, &self.directories.all, &self.missing.all)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttachEvent {
  pub(crate) dep: InternedPath,
  pub(crate) raw: InternedPath,
  pub(crate) kind: FsEventKind,
}

pub(crate) struct SubscriptionDelta {
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_files: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_directories: Vec<InternedPath>,
  #[cfg_attr(not(feature = "testing"), allow(dead_code))]
  pub(crate) added_missing: Vec<InternedPath>,
  pub(crate) dirs_to_scan: Vec<InternedPath>,
  pub(crate) attach_events: Vec<AttachEvent>,
  pub(crate) deferred_prune: Vec<InternedPath>,
}

/// Logical subscription state (files, directories, missing) and persisted
/// resolution chains backed by `WatcherManager`.
pub(crate) struct SubscriptionState {
  files: SubscriptionTracker,
  directories: SubscriptionTracker,
  missing: SubscriptionTracker,
  logical_files: InternedPathDashSet,
  logical_directories: InternedPathDashSet,
  logical_missing: InternedPathDashSet,
  resolutions: Mutex<FxHashMap<LogicalKey, Vec<ResolvedTarget>>>,
  pub(crate) manager: Arc<WatcherManager>,
}

impl Default for SubscriptionState {
  fn default() -> Self {
    Self::new(Arc::new(WatcherManager::default()))
  }
}

impl SubscriptionState {
  pub(crate) fn new(manager: Arc<WatcherManager>) -> Self {
    Self {
      files: SubscriptionTracker::default(),
      directories: SubscriptionTracker::default(),
      missing: SubscriptionTracker::default(),
      logical_files: InternedPathDashSet::default(),
      logical_directories: InternedPathDashSet::default(),
      logical_missing: InternedPathDashSet::default(),
      resolutions: Mutex::new(FxHashMap::default()),
      manager,
    }
  }

  pub(crate) fn reset(&self) {
    self.files.reset_deltas();
    self.directories.reset_deltas();
    self.missing.reset_deltas();
  }

  pub(crate) fn view(&self) -> SubscriptionView<'_> {
    SubscriptionView {
      files: &self.files,
      directories: &self.directories,
      missing: &self.missing,
      follow_symlinks: self.manager.follow_symlinks,
    }
  }

  pub(crate) fn collect_time_info_entries(&self) -> (TimeInfoEntries, TimeInfoEntries) {
    collect_time_info_entries(&self.manager)
  }

  pub(crate) fn index_sizes(&self) -> (usize, usize) {
    (
      self
        .manager
        .directories
        .iter()
        .map(|entry| entry.files.len())
        .sum(),
      self.logical_files.len() + self.logical_directories.len() + self.logical_missing.len(),
    )
  }

  #[cfg(feature = "testing")]
  pub(crate) fn context_index_len(&self) -> usize {
    self
      .manager
      .directories
      .iter()
      .map(|entry| entry.context_files.len() + entry.directories.len())
      .sum()
  }

  fn remove_logical_subscription(
    &self,
    kind: LogicalKind,
    logical_set: &InternedPathDashSet,
    logical_path: &InternedPath,
    removed_dir_targets: &mut InternedPathSet,
    removed_file_targets: &mut InternedPathSet,
    removed_missing_targets: &mut InternedPathSet,
  ) {
    if logical_set.remove(logical_path).is_none() {
      return;
    }
    let targets = self
      .resolutions
      .lock()
      .expect("resolutions lock poisoned")
      .remove(&LogicalKey {
        kind,
        path: logical_path.clone(),
      });
    let Some(targets) = targets else {
      return;
    };
    for resolved in targets {
      match resolved {
        ResolvedTarget::Directory(target) => {
          self.directories.remove_target(&target);
          self
            .manager
            .remove_directory_subscription(&target, logical_path);
          removed_dir_targets.insert(target);
        }
        ResolvedTarget::File(target) => {
          self.files.remove_target(&target);
          self
            .manager
            .remove_file_subscription(&target, WatcherSubKind::File, logical_path);
          removed_file_targets.insert(target);
        }
        ResolvedTarget::Missing(target) => {
          self.missing.remove_target(&target);
          self
            .manager
            .remove_file_subscription(&target, WatcherSubKind::Missing, logical_path);
          removed_missing_targets.insert(target);
        }
      }
    }
  }

  async fn resolve_file_targets(
    &self,
    resolver: &mut Option<LinkResolver>,
    logical_path: &InternedPath,
  ) -> Vec<InternedPath> {
    let Some(resolver) = resolver.as_mut() else {
      return vec![logical_path.clone()];
    };
    let resolved = resolver.resolve(logical_path);
    let mut targets = Vec::with_capacity(resolved.len());
    for inner in resolved.iter() {
      if inner == logical_path || !self.manager.is_ignored_path(inner.as_ref()).await {
        targets.push(inner.clone());
      }
    }
    targets
  }

  async fn resolve_directory_targets(
    &self,
    resolver: &mut Option<LinkResolver>,
    logical_path: &InternedPath,
  ) -> Vec<ResolvedTarget> {
    let Some(resolver) = resolver.as_mut() else {
      return vec![ResolvedTarget::Directory(logical_path.clone())];
    };
    let norm_logical = normalize_dir_path(logical_path);
    let resolved = resolver.resolve(logical_path);
    let mut targets = Vec::with_capacity(resolved.len());
    for (idx, inner) in resolved.iter().enumerate() {
      let accepted = *inner == norm_logical || !self.manager.is_ignored_path(inner.as_ref()).await;
      if accepted {
        if idx == 0 {
          targets.push(ResolvedTarget::Directory(inner.clone()));
        } else {
          targets.push(ResolvedTarget::File(inner.clone()));
        }
      }
    }
    targets
  }

  fn attach_file_target(
    &self,
    target: &InternedPath,
    kind: FileTargetKind,
    logical_path: &InternedPath,
    start_ms: u64,
    seen_scan_dirs: &mut InternedPathSet,
    dirs_to_scan: &mut Vec<InternedPath>,
  ) -> Option<FsEventKind> {
    let (tracker, sub_kind) = match kind {
      FileTargetKind::File => (&self.files, WatcherSubKind::File),
      FileTargetKind::Missing => (&self.missing, WatcherSubKind::Missing),
    };
    tracker.add_target(target);
    let outcome = self
      .manager
      .attach_file(target, sub_kind, logical_path, start_ms)?;
    if outcome.needs_initial_scan && seen_scan_dirs.insert(outcome.dir.clone()) {
      dirs_to_scan.push(outcome.dir);
    }
    outcome.event.map(|(_, ev_kind)| ev_kind)
  }

  /// Apply incremental subscription diff to `WatcherManager`.
  ///
  /// - Removals run with zero JS `ignored` calls and zero filesystem syscalls.
  /// - Additions register each accepted path into its `DirectoryWatcher`
  ///   immediately after its `ignored` check completes, so mid-batch snapshots
  ///   and live events see already-registered files immediately.
  #[inline(never)]
  pub(crate) async fn update_with_start_time(
    &self,
    files: (Vec<InternedPath>, Vec<InternedPath>),
    directories: (Vec<InternedPath>, Vec<InternedPath>),
    missing: (Vec<InternedPath>, Vec<InternedPath>),
    start_time: SystemTime,
  ) -> Result<SubscriptionDelta> {
    let start_ms = system_time_to_millis(start_time);
    let mut base_dir: Option<PathBuf> = None;

    let added_dir_candidates: Vec<InternedPath> = directories
      .0
      .into_iter()
      .map(|path| absolutize_path(path, &mut base_dir))
      .collect();
    let defer_dir_prune = !added_dir_candidates.is_empty();

    let mut removed_dir_targets = InternedPathSet::default();
    let mut removed_file_targets = InternedPathSet::default();
    let mut removed_missing_targets = InternedPathSet::default();

    for path in files.1 {
      let path = absolutize_path(path, &mut base_dir);
      self.remove_logical_subscription(
        LogicalKind::File,
        &self.logical_files,
        &path,
        &mut removed_dir_targets,
        &mut removed_file_targets,
        &mut removed_missing_targets,
      );
    }

    for path in missing.1 {
      let path = absolutize_path(path, &mut base_dir);
      self.remove_logical_subscription(
        LogicalKind::Missing,
        &self.logical_missing,
        &path,
        &mut removed_dir_targets,
        &mut removed_file_targets,
        &mut removed_missing_targets,
      );
    }

    for path in directories.1 {
      let path = absolutize_path(path, &mut base_dir);
      self.remove_logical_subscription(
        LogicalKind::Directory,
        &self.logical_directories,
        &path,
        &mut removed_dir_targets,
        &mut removed_file_targets,
        &mut removed_missing_targets,
      );
    }

    let mut dirs_to_scan = Vec::new();
    let mut seen_scan_dirs = InternedPathSet::default();
    let mut attach_events = Vec::new();
    let mut resolver = self.manager.follow_symlinks.then(LinkResolver::default);

    let mut added_files = Vec::new();
    for path in files.0 {
      let path = absolutize_path(path, &mut base_dir);
      if self.logical_files.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let targets = self.resolve_file_targets(&mut resolver, &path).await;
      if self.logical_files.insert(path.clone()) {
        self
          .resolutions
          .lock()
          .expect("resolutions lock poisoned")
          .insert(
            LogicalKey {
              kind: LogicalKind::File,
              path: path.clone(),
            },
            targets.iter().cloned().map(ResolvedTarget::File).collect(),
          );
        let (mut emitted_change, mut emitted_remove) = (false, false);
        for target in &targets {
          if let Some(ev_kind) = self.attach_file_target(
            target,
            FileTargetKind::File,
            &path,
            start_ms,
            &mut seen_scan_dirs,
            &mut dirs_to_scan,
          ) {
            push_unique_attach_event(
              &mut attach_events,
              &path,
              ev_kind,
              &mut emitted_change,
              &mut emitted_remove,
            );
          }
        }
        added_files.push(path);
      }
    }

    let mut added_directories = Vec::new();
    for path in added_dir_candidates {
      if self.logical_directories.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let targets = self.resolve_directory_targets(&mut resolver, &path).await;
      if self.logical_directories.insert(path.clone()) {
        self
          .resolutions
          .lock()
          .expect("resolutions lock poisoned")
          .insert(
            LogicalKey {
              kind: LogicalKind::Directory,
              path: path.clone(),
            },
            targets.clone(),
          );
        let (mut emitted_hop_change, mut emitted_hop_remove) = (false, false);
        for resolved in &targets {
          match resolved {
            ResolvedTarget::Directory(target) => {
              self.directories.add_target(target);
              let outcome = self.manager.attach_directory(target, &path, start_ms);
              for (ev_path, ev_kind) in outcome.events {
                if ev_kind == FsEventKind::Remove && normalize_dir_path(&ev_path) == outcome.norm {
                  if !emitted_hop_remove {
                    emitted_hop_remove = true;
                    attach_events.push(AttachEvent {
                      dep: path.clone(),
                      raw: path.clone(),
                      kind: FsEventKind::Remove,
                    });
                  }
                } else {
                  if ev_path == path && ev_kind != FsEventKind::Remove {
                    emitted_hop_change = true;
                  }
                  attach_events.push(AttachEvent {
                    dep: path.clone(),
                    raw: ev_path,
                    kind: ev_kind,
                  });
                }
              }
              if outcome.needs_initial_scan {
                if seen_scan_dirs.insert(outcome.norm.clone()) {
                  dirs_to_scan.push(outcome.norm);
                }
              } else if !outcome.nested_subdirs.is_empty() {
                let (sub_dirs_to_scan, sub_events) = self.manager.attach_existing_nested_subdirs(
                  &outcome.norm,
                  outcome.nested_subdirs,
                  start_ms,
                );
                for (ev_path, ev_kind) in sub_events {
                  attach_events.push(AttachEvent {
                    dep: path.clone(),
                    raw: ev_path,
                    kind: ev_kind,
                  });
                }
                for sub in sub_dirs_to_scan {
                  if seen_scan_dirs.insert(sub.clone()) {
                    dirs_to_scan.push(sub);
                  }
                }
              }
            }
            ResolvedTarget::File(target) => {
              if let Some(ev_kind) = self.attach_file_target(
                target,
                FileTargetKind::File,
                &path,
                start_ms,
                &mut seen_scan_dirs,
                &mut dirs_to_scan,
              ) {
                push_unique_attach_event(
                  &mut attach_events,
                  &path,
                  ev_kind,
                  &mut emitted_hop_change,
                  &mut emitted_hop_remove,
                );
              }
            }
            ResolvedTarget::Missing(target) => {
              if let Some(ev_kind) = self.attach_file_target(
                target,
                FileTargetKind::Missing,
                &path,
                start_ms,
                &mut seen_scan_dirs,
                &mut dirs_to_scan,
              ) {
                push_unique_attach_event(
                  &mut attach_events,
                  &path,
                  ev_kind,
                  &mut emitted_hop_change,
                  &mut emitted_hop_remove,
                );
              }
            }
          }
        }
        added_directories.push(path);
      }
    }

    let mut added_missing = Vec::new();
    for path in missing.0 {
      let path = absolutize_path(path, &mut base_dir);
      if self.logical_missing.contains(&path) {
        continue;
      }
      if self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let targets = self.resolve_file_targets(&mut resolver, &path).await;
      if self.logical_missing.insert(path.clone()) {
        self
          .resolutions
          .lock()
          .expect("resolutions lock poisoned")
          .insert(
            LogicalKey {
              kind: LogicalKind::Missing,
              path: path.clone(),
            },
            targets
              .iter()
              .cloned()
              .map(ResolvedTarget::Missing)
              .collect(),
          );
        let (mut emitted_change, mut emitted_remove) = (false, false);
        for target in &targets {
          if let Some(ev_kind) = self.attach_file_target(
            target,
            FileTargetKind::Missing,
            &path,
            start_ms,
            &mut seen_scan_dirs,
            &mut dirs_to_scan,
          ) {
            push_unique_attach_event(
              &mut attach_events,
              &path,
              ev_kind,
              &mut emitted_change,
              &mut emitted_remove,
            );
          }
        }
        added_missing.push(path);
      }
    }

    if !added_missing.is_empty()
      && attach_events
        .iter()
        .any(|ev| ev.kind == FsEventKind::Remove)
    {
      let missing_norm: InternedPathSet = added_missing.iter().map(normalize_dir_path).collect();
      attach_events.retain(|ev| {
        ev.kind != FsEventKind::Remove
          || (!self.logical_missing.contains(&ev.dep)
            && !missing_norm.contains(&normalize_dir_path(&ev.dep)))
      });
    }

    let mut deferred_prune = Vec::new();
    for target in removed_dir_targets {
      if let Some(norm) = self.manager.prune_directory(&target, defer_dir_prune).await {
        deferred_prune.push(norm);
      }
    }
    for target in removed_file_targets {
      self
        .manager
        .prune_file_record(&target, WatcherSubKind::File);
    }
    for target in removed_missing_targets {
      self
        .manager
        .prune_file_record(&target, WatcherSubKind::Missing);
    }

    Ok(SubscriptionDelta {
      added_files,
      added_directories,
      added_missing,
      dirs_to_scan,
      attach_events,
      deferred_prune,
    })
  }
}

fn push_unique_attach_event(
  attach_events: &mut Vec<AttachEvent>,
  dep: &InternedPath,
  kind: FsEventKind,
  emitted_change: &mut bool,
  emitted_remove: &mut bool,
) {
  let slot = match kind {
    FsEventKind::Remove => emitted_remove,
    FsEventKind::Change | FsEventKind::Create => emitted_change,
  };
  if !*slot {
    *slot = true;
    attach_events.push(AttachEvent {
      dep: dep.clone(),
      raw: dep.clone(),
      kind,
    });
  }
}

fn absolutize_path(path: InternedPath, base_dir: &mut Option<PathBuf>) -> InternedPath {
  if path.is_absolute() {
    return path;
  }
  let dir = base_dir.get_or_insert_with(|| std::env::current_dir().unwrap_or_default());
  InternedPath::from(dir.join(path.as_ref()))
}
