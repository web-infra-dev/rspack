mod time_info;

use std::{
  collections::hash_map::Entry,
  sync::{Arc, Mutex},
  time::SystemTime,
};

use rspack_error::Result;
use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathDashMap, InternedPathDashSet, InternedPathMap,
  InternedPathSet, Utf8PathBuf as PathBuf,
};
use rspack_util::time::system_time_to_millis;
use time_info::collect_time_info_entries;

use crate::{
  FsEventKind, TimeInfoEntries,
  directory_watcher::WatcherSubKind,
  link_resolver::LinkResolver,
  watcher_manager::{WatcherManager, normalize_dir_path},
};

#[derive(Clone)]
enum FileResolution {
  Direct,
  Targets(Arc<[InternedPath]>),
}

impl FileResolution {
  fn as_slice<'a>(&'a self, logical: &'a InternedPath) -> &'a [InternedPath] {
    match self {
      Self::Direct => std::slice::from_ref(logical),
      Self::Targets(targets) => targets,
    }
  }
}

struct DirResolution {
  target: Option<InternedPath>,
  hops: Box<[InternedPath]>,
}

#[derive(Default)]
struct LogicalSubscriptions {
  files: InternedPathMap<FileResolution>,
  directories: InternedPathMap<DirResolution>,
  missing: InternedPathMap<FileResolution>,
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
  logical: Mutex<LogicalSubscriptions>,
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
      logical: Mutex::new(LogicalSubscriptions::default()),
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
    let logical_count = {
      let logical = self.logical.lock().expect("logical lock poisoned");
      logical.files.len() + logical.directories.len() + logical.missing.len()
    };
    (
      self
        .manager
        .directories
        .iter()
        .map(|entry| entry.files.len())
        .sum(),
      logical_count,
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

  fn remove_file_or_missing(
    &self,
    sub_kind: WatcherSubKind,
    logical_path: &InternedPath,
    removed_targets: &mut InternedPathSet,
  ) {
    let removed = {
      let mut logical = self.logical.lock().expect("logical lock poisoned");
      match sub_kind {
        WatcherSubKind::File => logical.files.remove(logical_path),
        WatcherSubKind::Missing => logical.missing.remove(logical_path),
        WatcherSubKind::Directory | WatcherSubKind::DirectoryHop => None,
      }
    };
    let Some(res) = removed else {
      return;
    };
    let tracker = match sub_kind {
      WatcherSubKind::File => &self.files,
      WatcherSubKind::Missing => &self.missing,
      WatcherSubKind::Directory | WatcherSubKind::DirectoryHop => unreachable!(),
    };
    for target in res.as_slice(logical_path) {
      tracker.remove_target(target);
      self
        .manager
        .remove_file_subscription(target, sub_kind, logical_path);
      removed_targets.insert(target.clone());
    }
  }

  fn remove_directory(
    &self,
    logical_path: &InternedPath,
    removed_dir_targets: &mut InternedPathSet,
    removed_file_targets: &mut InternedPathSet,
  ) {
    let removed = self
      .logical
      .lock()
      .expect("logical lock poisoned")
      .directories
      .remove(logical_path);
    let Some(res) = removed else {
      return;
    };
    if let Some(target) = res.target {
      self.directories.remove_target(&target);
      self
        .manager
        .remove_directory_subscription(&target, logical_path);
      removed_dir_targets.insert(target);
    }
    for hop in res.hops {
      self.files.remove_target(&hop);
      self
        .manager
        .remove_file_subscription(&hop, WatcherSubKind::DirectoryHop, logical_path);
      removed_file_targets.insert(hop);
    }
  }

  async fn resolve_file_targets(
    &self,
    resolver: &mut Option<LinkResolver>,
    logical_path: &InternedPath,
  ) -> FileResolution {
    let Some(resolver) = resolver.as_mut() else {
      return FileResolution::Direct;
    };
    let resolved = resolver.resolve(logical_path);
    let mut targets = Vec::with_capacity(resolved.len());
    for inner in resolved.iter() {
      if inner == logical_path || !self.manager.is_ignored_path(inner.as_ref()).await {
        targets.push(inner.clone());
      }
    }
    if targets.as_slice() == std::slice::from_ref(logical_path) {
      FileResolution::Direct
    } else {
      FileResolution::Targets(Arc::from(targets))
    }
  }

  async fn resolve_directory_targets(
    &self,
    resolver: &mut Option<LinkResolver>,
    logical_path: &InternedPath,
  ) -> DirResolution {
    let Some(resolver) = resolver.as_mut() else {
      return DirResolution {
        target: Some(logical_path.clone()),
        hops: Box::default(),
      };
    };
    let norm_logical = normalize_dir_path(logical_path);
    let resolved = resolver.resolve(logical_path);
    let mut target = None;
    let mut hops = Vec::with_capacity(resolved.len().saturating_sub(1));
    for (idx, inner) in resolved.iter().enumerate() {
      let accepted = *inner == norm_logical || !self.manager.is_ignored_path(inner.as_ref()).await;
      if accepted {
        if idx == 0 {
          target = Some(inner.clone());
        } else {
          hops.push(inner.clone());
        }
      }
    }
    DirResolution {
      target,
      hops: hops.into_boxed_slice(),
    }
  }

  fn attach_file_target(
    &self,
    target: &InternedPath,
    sub_kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_ms: u64,
    seen_scan_dirs: &mut InternedPathSet,
    dirs_to_scan: &mut Vec<InternedPath>,
  ) -> Option<FsEventKind> {
    let tracker = match sub_kind {
      WatcherSubKind::File | WatcherSubKind::DirectoryHop => &self.files,
      WatcherSubKind::Missing => &self.missing,
      WatcherSubKind::Directory => unreachable!(),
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

  #[allow(clippy::too_many_arguments)]
  async fn add_file_or_missing_subscriptions(
    &self,
    paths: Vec<InternedPath>,
    sub_kind: WatcherSubKind,
    base_dir: &mut Option<PathBuf>,
    resolver: &mut Option<LinkResolver>,
    start_ms: u64,
    seen_scan_dirs: &mut InternedPathSet,
    dirs_to_scan: &mut Vec<InternedPath>,
    attach_events: &mut Vec<AttachEvent>,
  ) -> Vec<InternedPath> {
    let mut added = Vec::new();
    for path in paths {
      let path = absolutize_path(path, base_dir);
      let already_watched = {
        let logical = self.logical.lock().expect("logical lock poisoned");
        match sub_kind {
          WatcherSubKind::File => logical.files.contains_key(&path),
          WatcherSubKind::Missing => logical.missing.contains_key(&path),
          WatcherSubKind::Directory | WatcherSubKind::DirectoryHop => false,
        }
      };
      if already_watched || self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let resolution = self.resolve_file_targets(resolver, &path).await;
      let stored = resolution.clone();
      let inserted = {
        let mut logical = self.logical.lock().expect("logical lock poisoned");
        let map = match sub_kind {
          WatcherSubKind::File => &mut logical.files,
          WatcherSubKind::Missing => &mut logical.missing,
          WatcherSubKind::Directory | WatcherSubKind::DirectoryHop => unreachable!(),
        };
        match map.entry(path.clone()) {
          Entry::Vacant(slot) => {
            slot.insert(stored);
            true
          }
          Entry::Occupied(_) => false,
        }
      };
      if inserted {
        let (mut emitted_change, mut emitted_remove) = (false, false);
        for target in resolution.as_slice(&path) {
          if let Some(ev_kind) = self.attach_file_target(
            target,
            sub_kind,
            &path,
            start_ms,
            seen_scan_dirs,
            dirs_to_scan,
          ) {
            push_unique_attach_event(
              attach_events,
              &path,
              ev_kind,
              &mut emitted_change,
              &mut emitted_remove,
            );
          }
        }
        added.push(path);
      }
    }
    added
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
      self.remove_file_or_missing(WatcherSubKind::File, &path, &mut removed_file_targets);
    }

    for path in missing.1 {
      let path = absolutize_path(path, &mut base_dir);
      self.remove_file_or_missing(WatcherSubKind::Missing, &path, &mut removed_missing_targets);
    }

    for path in directories.1 {
      let path = absolutize_path(path, &mut base_dir);
      self.remove_directory(&path, &mut removed_dir_targets, &mut removed_file_targets);
    }

    let mut dirs_to_scan = Vec::new();
    let mut seen_scan_dirs = InternedPathSet::default();
    let mut attach_events = Vec::new();
    let mut resolver = self
      .manager
      .follow_symlinks
      .then(|| LinkResolver::new(Arc::clone(&self.manager.input_fs)));

    let added_files = self
      .add_file_or_missing_subscriptions(
        files.0,
        WatcherSubKind::File,
        &mut base_dir,
        &mut resolver,
        start_ms,
        &mut seen_scan_dirs,
        &mut dirs_to_scan,
        &mut attach_events,
      )
      .await;

    let mut added_directories = Vec::new();
    for path in added_dir_candidates {
      let already_watched = self
        .logical
        .lock()
        .expect("logical lock poisoned")
        .directories
        .contains_key(&path);
      if already_watched || self.manager.is_ignored_path(path.as_ref()).await {
        continue;
      }
      let resolution = self.resolve_directory_targets(&mut resolver, &path).await;
      let target = resolution.target.clone();
      let hops = resolution.hops.clone();
      let inserted = match self
        .logical
        .lock()
        .expect("logical lock poisoned")
        .directories
        .entry(path.clone())
      {
        Entry::Vacant(slot) => {
          slot.insert(resolution);
          true
        }
        Entry::Occupied(_) => false,
      };
      if inserted {
        let (mut emitted_hop_change, mut emitted_hop_remove) = (false, false);
        if let Some(target) = &target {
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
        for hop in hops.iter() {
          if let Some(ev_kind) = self.attach_file_target(
            hop,
            WatcherSubKind::DirectoryHop,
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
        added_directories.push(path);
      }
    }

    let added_missing = self
      .add_file_or_missing_subscriptions(
        missing.0,
        WatcherSubKind::Missing,
        &mut base_dir,
        &mut resolver,
        start_ms,
        &mut seen_scan_dirs,
        &mut dirs_to_scan,
        &mut attach_events,
      )
      .await;

    if !added_missing.is_empty()
      && attach_events
        .iter()
        .any(|ev| ev.kind == FsEventKind::Remove)
    {
      let missing_norm: InternedPathSet = added_missing.iter().map(normalize_dir_path).collect();
      let logical = self.logical.lock().expect("logical lock poisoned");
      attach_events.retain(|ev| {
        ev.kind != FsEventKind::Remove
          || (!logical.missing.contains_key(&ev.dep)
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
  let dir = base_dir.get_or_insert_with(|| {
    std::env::current_dir().map_or_else(|_| PathBuf::new(), AssertUtf8::assert_utf8)
  });
  InternedPath::from(dir.join(path.as_path()))
}
