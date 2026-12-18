use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

use super::WatcherManager;
use crate::{
  TimeInfoEntries, TimeInfoEntry,
  directory_watcher::DirectoryWatcher,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  symlink_scope::compute_scc_safe_times,
  time::{FileTime, ReportedBaseline, disk_mtime, metadata_mtime, mtime_safe_time},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirDiskState {
  Directory,
  /// Path is not a directory, but a file or dangling symlink occupies it on disk.
  NonDirectoryEntry,
  Absent,
}

enum AbsentDirProbe {
  Directory { mtime: SystemTime },
  NonDirectoryEntry,
  Absent,
}

struct DirSummary {
  logical_dirs: Vec<LogicalPath>,
  disk_state: DirDiskState,
  safe_time: u64,
}

/// Single-pass time-info snapshot over `DirectoryWatcher` instances.
/// Acquires each shard once without nesting locks or performing per-file parent lookups.
pub(super) fn collect_time_info_entries(
  manager: &WatcherManager,
) -> (TimeInfoEntries, TimeInfoEntries) {
  let mut collector = TimeInfoCollector::new(manager.directories.len());
  collector.scan_watchers(manager);
  collector.stat_untracked_files();
  collector.probe_absent_dirs();
  collector.emit_existence_entries(manager.follow_symlinks);
  collector.propagate_ancestor_safe_times();
  collector.propagate_scc_safe_times(manager);
  collector.project_followed_symlink_trees(manager);
  collector.finish()
}

struct TimeInfoCollector {
  file_timestamps: TimeInfoEntries,
  dir_summaries: FxHashMap<InternedPath, DirSummary>,
  nested_children: FxHashMap<InternedPath, Vec<InternedPath>>,
  dw_safe_times: Vec<(InternedPath, u64)>,
  missing_dir_entries: Vec<InternedPath>,
  non_nested_dirs: Vec<InternedPath>,
  untracked_files: Vec<(InternedPath, InternedPath)>,
  has_absent_dir: bool,
  has_non_dir_entry: bool,
}

impl TimeInfoCollector {
  fn new(dir_count: usize) -> Self {
    Self {
      file_timestamps: TimeInfoEntries::with_capacity(dir_count * 4),
      dir_summaries: FxHashMap::with_capacity_and_hasher(dir_count, Default::default()),
      nested_children: FxHashMap::default(),
      dw_safe_times: Vec::with_capacity(dir_count),
      missing_dir_entries: Vec::new(),
      non_nested_dirs: Vec::new(),
      untracked_files: Vec::new(),
      has_absent_dir: false,
      has_non_dir_entry: false,
    }
  }

  fn scan_watchers(&mut self, manager: &WatcherManager) {
    let track_scc = manager.has_dir_symlinks();
    for entry in manager.directories.iter() {
      self.scan_directory_watcher(entry.value(), manager.follow_symlinks, track_scc);
    }
  }

  fn scan_directory_watcher(
    &mut self,
    dw: &DirectoryWatcher,
    follow_symlinks: bool,
    track_scc: bool,
  ) {
    let mut local_safe_time = dw.latest_directory_event_time();
    let exported_files = self.export_recorded_files(dw, &mut local_safe_time);
    self.collect_unexported_subscribers(dw, &exported_files);

    if !dw.nested_watching {
      self.non_nested_dirs.extend(dw.directories.iter().cloned());
    } else if track_scc {
      let mut children = dw.nested_child_dirs();
      children.extend(dw.followed_dir_symlinks.values().cloned());
      self.nested_children.insert(dw.path.clone(), children);
    }
    if local_safe_time > 0 {
      self.dw_safe_times.push((dw.path.clone(), local_safe_time));
    }
    if dw.is_active_directory() {
      let summary = build_dir_summary(dw, local_safe_time, follow_symlinks);
      if summary.disk_state == DirDiskState::Absent {
        self.has_absent_dir = true;
      }
      self.dir_summaries.insert(dw.path.clone(), summary);
    }
  }

  fn export_recorded_files(
    &mut self,
    dw: &DirectoryWatcher,
    local_safe_time: &mut u64,
  ) -> InternedPathSet {
    let mut exported = InternedPathSet::default();
    for (path, rec) in &dw.files {
      if let Some(ft) = rec.time {
        let ft = ft.narrowed();
        *local_safe_time = (*local_safe_time).max(ft.safe_time);
        self
          .file_timestamps
          .push((path.as_str().to_owned(), ft.to_time_info_entry()));
        exported.insert(path.clone());
      }
    }
    exported
  }

  fn collect_unexported_subscribers(
    &mut self,
    dw: &DirectoryWatcher,
    exported_files: &InternedPathSet,
  ) {
    for (target, entry_subs) in dw.entry_subscribers().iter() {
      let path = target.as_interned();
      if exported_files.contains(path) {
        continue;
      }
      let has_file = entry_subs.has_file();
      let has_missing = entry_subs.has_missing();
      if !has_file && !has_missing {
        continue;
      }
      if is_known_subdir_entry(dw, path) {
        self.missing_dir_entries.push(path.clone());
        continue;
      }
      if has_missing && !has_file {
        self
          .file_timestamps
          .push((path.as_str().to_owned(), TimeInfoEntry::Null));
      } else {
        self.untracked_files.push((dw.path.clone(), path.clone()));
      }
    }
  }

  fn stat_untracked_files(&mut self) {
    for (dw_path, path) in std::mem::take(&mut self.untracked_files) {
      let info = disk_mtime(&path)
        .map(FileTime::initial)
        .map_or(TimeInfoEntry::Null, |ft| {
          if ft.safe_time > 0 {
            self.dw_safe_times.push((dw_path, ft.safe_time));
          }
          ft.to_time_info_entry()
        });
      self.file_timestamps.push((path.as_str().to_owned(), info));
    }
  }

  fn probe_absent_dirs(&mut self) {
    if !self.has_absent_dir {
      return;
    }
    for (norm, summary) in &mut self.dir_summaries {
      if summary.disk_state != DirDiskState::Absent {
        continue;
      }
      match probe_absent_dir(norm) {
        AbsentDirProbe::Directory { mtime } => {
          summary.disk_state = DirDiskState::Directory;
          summary.safe_time = summary.safe_time.max(mtime_safe_time(mtime));
          if summary.safe_time > 0 {
            self.dw_safe_times.push((norm.clone(), summary.safe_time));
          }
        }
        AbsentDirProbe::NonDirectoryEntry => {
          summary.disk_state = DirDiskState::NonDirectoryEntry;
          self.has_non_dir_entry = true;
        }
        AbsentDirProbe::Absent => {}
      }
    }
  }

  fn emit_existence_entries(&mut self, follow_symlinks: bool) {
    let mut seen_existence_dirs = InternedPathSet::default();
    for path in std::mem::take(&mut self.missing_dir_entries) {
      let norm = normalize_dir_path(&path);
      let suppress = self.dir_summaries.get(&norm).is_some_and(|summary| {
        (follow_symlinks
          || summary
            .logical_dirs
            .iter()
            .any(|logical| logical.as_interned() == &path))
          && summary.disk_state != DirDiskState::NonDirectoryEntry
      });
      if !suppress && seen_existence_dirs.insert(path.clone()) {
        self.file_timestamps.push((
          path.as_str().to_owned(),
          TimeInfoEntry::ExistenceOnlyTimeEntry,
        ));
      }
    }

    for subdir in std::mem::take(&mut self.non_nested_dirs) {
      if !self.dir_summaries.contains_key(&subdir) && seen_existence_dirs.insert(subdir.clone()) {
        self.file_timestamps.push((
          subdir.as_str().to_owned(),
          TimeInfoEntry::ExistenceOnlyTimeEntry,
        ));
      }
    }
  }

  fn propagate_ancestor_safe_times(&mut self) {
    for (dw_path, safe_time) in std::mem::take(&mut self.dw_safe_times) {
      for ancestor in dw_path.ancestors() {
        let norm = normalize_dir_path(&InternedPath::from(ancestor));
        if let Some(summary) = self.dir_summaries.get_mut(&norm)
          && summary.disk_state == DirDiskState::Directory
        {
          summary.safe_time = summary.safe_time.max(safe_time);
        }
      }
    }
  }

  fn propagate_scc_safe_times(&mut self, manager: &WatcherManager) {
    if !manager.has_dir_symlinks() || self.nested_children.is_empty() {
      return;
    }
    let mut scc_nodes: FxHashMap<InternedPath, (u64, Vec<InternedPath>)> =
      FxHashMap::with_capacity_and_hasher(self.dir_summaries.len(), Default::default());
    for (path, summary) in &self.dir_summaries {
      if summary.disk_state == DirDiskState::Directory {
        let children = self.nested_children.remove(path).unwrap_or_default();
        scc_nodes.insert(path.clone(), (summary.safe_time, children));
      }
    }
    let safe_times = compute_scc_safe_times(&scc_nodes);
    for (path, safe_time) in safe_times {
      if let Some(summary) = self.dir_summaries.get_mut(&path) {
        summary.safe_time = summary.safe_time.max(safe_time);
      }
    }
  }

  fn project_followed_symlink_trees(&mut self, manager: &WatcherManager) {
    if !manager.follow_symlinks
      || (!manager.has_dir_symlinks() && manager.symlink_scopes.is_empty())
    {
      return;
    }

    let (owner_edges, waiting_edges) = manager.symlink_scopes.snapshot_edges();
    let mut waiting_by_parent: InternedPathMap<Vec<(InternedPath, InternedPath)>> =
      InternedPathMap::default();
    for (parent_dir, entry_path, real_path) in waiting_edges {
      waiting_by_parent
        .entry(parent_dir)
        .or_default()
        .push((entry_path, real_path));
    }
    for (parent_dir, entry_path, real_path) in owner_edges {
      let already_followed = manager
        .directories
        .get(&parent_dir)
        .is_some_and(|dw| dw.followed_dir_symlinks.contains_key(&entry_path));
      if !already_followed {
        waiting_by_parent
          .entry(parent_dir)
          .or_default()
          .push((entry_path, real_path));
      }
    }

    let mut alias_edges = Vec::new();
    for entry in manager.directories.iter() {
      let dw = entry.value();
      if !dw.nested_watching {
        continue;
      }
      for (entry_path, real_path) in &dw.followed_dir_symlinks {
        alias_edges.push((dw.path.clone(), entry_path.clone(), real_path.clone()));
      }
      if let Some(waiting) = waiting_by_parent.get(&dw.path) {
        for (entry_path, real_path) in waiting {
          alias_edges.push((dw.path.clone(), entry_path.clone(), real_path.clone()));
        }
      }
    }

    fn project_symlink_tree(
      target_path: &InternedPath,
      prefix: &InternedPath,
      manager: &WatcherManager,
      waiting_by_parent: &InternedPathMap<Vec<(InternedPath, InternedPath)>>,
      dir_summaries: &mut FxHashMap<InternedPath, DirSummary>,
      file_timestamps: &mut TimeInfoEntries,
      visited: &mut FxHashSet<InternedPath>,
    ) {
      if !visited.insert(target_path.clone()) {
        return;
      }
      let Some((files, real_children, followed_children)) =
        manager.directories.get(target_path).map(|dw| {
          let files: Vec<(InternedPath, FileTime)> = dw
            .files
            .iter()
            .filter_map(|(path, rec)| rec.time.map(|ft| (path.clone(), ft)))
            .collect();
          let real_children = dw.nested_child_dirs();
          let followed_children: Vec<(InternedPath, InternedPath)> = dw
            .followed_dir_symlinks
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
          (files, real_children, followed_children)
        })
      else {
        visited.remove(target_path);
        return;
      };

      if let Some(summary) = dir_summaries.get_mut(target_path) {
        let lp = LogicalPath::new(prefix.clone());
        if !summary.logical_dirs.contains(&lp) {
          summary.logical_dirs.push(lp);
        }
      }

      for (file_path, ft) in files {
        if let Ok(rel) = file_path.as_path().strip_prefix(target_path.as_path())
          && !rel.as_str().is_empty()
        {
          let projected = prefix.join(rel);
          file_timestamps.push((
            projected.as_str().to_owned(),
            ft.narrowed().to_time_info_entry(),
          ));
        }
      }

      for child_path in real_children {
        if let Some(name) = child_path.file_name() {
          let next_prefix = InternedPath::from(prefix.join(name));
          project_symlink_tree(
            &child_path,
            &next_prefix,
            manager,
            waiting_by_parent,
            dir_summaries,
            file_timestamps,
            visited,
          );
        }
      }

      for (entry_path, real_path) in followed_children {
        if let Some(name) = entry_path.file_name() {
          let next_prefix = InternedPath::from(prefix.join(name));
          project_symlink_tree(
            &real_path,
            &next_prefix,
            manager,
            waiting_by_parent,
            dir_summaries,
            file_timestamps,
            visited,
          );
        }
      }

      if let Some(waiting) = waiting_by_parent.get(target_path) {
        for (entry_path, real_path) in waiting {
          if let Some(name) = entry_path.file_name() {
            let next_prefix = InternedPath::from(prefix.join(name));
            project_symlink_tree(
              real_path,
              &next_prefix,
              manager,
              waiting_by_parent,
              dir_summaries,
              file_timestamps,
              visited,
            );
          }
        }
      }

      visited.remove(target_path);
    }

    let mut visited_stack = FxHashSet::default();
    for (parent_path, entry_path, target_path) in alias_edges {
      visited_stack.clear();
      visited_stack.insert(parent_path);
      project_symlink_tree(
        &target_path,
        &entry_path,
        manager,
        &waiting_by_parent,
        &mut self.dir_summaries,
        &mut self.file_timestamps,
        &mut visited_stack,
      );
    }
  }

  fn finish(mut self) -> (TimeInfoEntries, TimeInfoEntries) {
    let present_file_names = self.collect_present_file_names();
    let mut directory_timestamps = TimeInfoEntries::with_capacity(self.dir_summaries.len());
    for summary in self.dir_summaries.into_values() {
      for logical in summary.logical_dirs {
        let name = logical.as_str().to_owned();
        match summary.disk_state {
          DirDiskState::Directory => {
            self
              .file_timestamps
              .push((name.clone(), TimeInfoEntry::ExistenceOnlyTimeEntry));
            directory_timestamps.push((
              name,
              TimeInfoEntry::OnlySafeTimeEntry {
                safe_time: summary.safe_time,
              },
            ));
          }
          DirDiskState::NonDirectoryEntry => {
            if !present_file_names.contains(&name) {
              self
                .file_timestamps
                .push((name.clone(), TimeInfoEntry::Null));
            }
            directory_timestamps.push((name, TimeInfoEntry::Null));
          }
          DirDiskState::Absent => {
            self
              .file_timestamps
              .push((name.clone(), TimeInfoEntry::Null));
            directory_timestamps.push((name, TimeInfoEntry::Null));
          }
        }
      }
    }
    (self.file_timestamps, directory_timestamps)
  }

  fn collect_present_file_names(&self) -> FxHashSet<String> {
    if !self.has_non_dir_entry {
      return FxHashSet::default();
    }
    self
      .file_timestamps
      .iter()
      .filter(|(_, entry)| !matches!(entry, TimeInfoEntry::Null))
      .map(|(name, _)| name.clone())
      .collect()
  }
}

fn is_known_subdir_entry(dw: &DirectoryWatcher, path: &InternedPath) -> bool {
  let norm = normalize_dir_path(path);
  dw.directories.contains(&norm)
    || dw
      .files
      .get(path)
      .is_some_and(|rec| matches!(rec.reported, ReportedBaseline::Directory(_)))
}

fn build_dir_summary(
  dw: &DirectoryWatcher,
  local_safe_time: u64,
  follow_symlinks: bool,
) -> DirSummary {
  let mut logical_dirs = dw.logical_directories();
  if follow_symlinks {
    logical_dirs.retain(|logical| logical.normalized_dir() == dw.path);
  }
  if (dw.parent_context.is_some() || dw.has_symlink_parent() || logical_dirs.is_empty())
    && !logical_dirs
      .iter()
      .any(|logical| logical.as_interned() == &dw.path)
  {
    logical_dirs.push(LogicalPath::new(dw.path.clone()));
  }
  let disk_state = if dw.exists_on_disk {
    DirDiskState::Directory
  } else {
    DirDiskState::Absent
  };
  DirSummary {
    logical_dirs,
    disk_state,
    safe_time: local_safe_time,
  }
}

fn probe_absent_dir(norm: &InternedPath) -> AbsentDirProbe {
  let os_path = os_dir_path(norm);
  match std::fs::metadata(&*os_path) {
    Ok(meta) if meta.is_dir() => metadata_mtime(&meta).map_or(AbsentDirProbe::Absent, |mtime| {
      AbsentDirProbe::Directory { mtime }
    }),
    Ok(_) => AbsentDirProbe::NonDirectoryEntry,
    Err(_) if std::fs::symlink_metadata(&*os_path).is_ok() => AbsentDirProbe::NonDirectoryEntry,
    Err(_) => AbsentDirProbe::Absent,
  }
}
