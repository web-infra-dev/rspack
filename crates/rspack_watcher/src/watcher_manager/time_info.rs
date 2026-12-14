use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

use super::{WatcherManager, normalize_dir_path, os_dir_path};
use crate::{
  TimeInfoEntries, TimeInfoEntry,
  directory_watcher::DirectoryWatcher,
  paths::LogicalPath,
  router::SmallVisited,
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
  collector.finish()
}

struct TimeInfoCollector {
  file_timestamps: TimeInfoEntries,
  dir_summaries: FxHashMap<InternedPath, DirSummary>,
  dw_safe_times: Vec<(InternedPath, u64)>,
  non_lexical_parents: FxHashMap<InternedPath, Vec<InternedPath>>,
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
      dw_safe_times: Vec::with_capacity(dir_count),
      non_lexical_parents: FxHashMap::default(),
      missing_dir_entries: Vec::new(),
      non_nested_dirs: Vec::new(),
      untracked_files: Vec::new(),
      has_absent_dir: false,
      has_non_dir_entry: false,
    }
  }

  fn scan_watchers(&mut self, manager: &WatcherManager) {
    for entry in manager.directories.iter() {
      self.scan_directory_watcher(entry.value(), manager.follow_symlinks);
    }
  }

  fn scan_directory_watcher(&mut self, dw: &DirectoryWatcher, follow_symlinks: bool) {
    let mut local_safe_time = dw.latest_directory_event_time();
    let exported_files = self.export_recorded_files(dw, &mut local_safe_time);
    self.collect_unexported_subscribers(dw, &exported_files);

    if !dw.nested_watching {
      self.non_nested_dirs.extend(dw.subdirs().cloned());
    }
    if local_safe_time > 0 {
      self.dw_safe_times.push((dw.path.clone(), local_safe_time));
    }
    if dw.routes().has_entry_forwards() {
      dw.routes()
        .for_each_entry_forward_pair(|target_file, parent| {
          if let Some(ft) = dw.files.get(target_file).and_then(|rec| rec.time) {
            let safe_time = ft.narrowed().safe_time;
            if safe_time > 0 {
              self.dw_safe_times.push((parent.clone(), safe_time));
            }
          }
        });
    }
    if dw.has_forward_parents() {
      let mut extra_parents = Vec::new();
      dw.routes()
        .for_each_non_lexical_forward_parent(&dw.path, |parent| {
          extra_parents.push(parent.clone());
        });
      if !extra_parents.is_empty() {
        self
          .non_lexical_parents
          .insert(dw.path.clone(), extra_parents);
      }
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
    for (target, entry_subs) in dw.routes().entry_subscribers().iter() {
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
    if self.non_lexical_parents.is_empty() {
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
      return;
    }

    let mut merged_safe_times: FxHashMap<InternedPath, u64> = FxHashMap::default();
    for (dw_path, safe_time) in std::mem::take(&mut self.dw_safe_times) {
      merged_safe_times
        .entry(dw_path)
        .and_modify(|existing| *existing = (*existing).max(safe_time))
        .or_insert(safe_time);
    }
    for (dw_path, safe_time) in merged_safe_times {
      let mut stack = vec![dw_path.clone()];
      let mut visited = SmallVisited::default();
      visited.insert(dw_path);
      while let Some(current) = stack.pop() {
        if let Some(summary) = self.dir_summaries.get_mut(&current)
          && summary.disk_state == DirDiskState::Directory
        {
          summary.safe_time = summary.safe_time.max(safe_time);
        }
        if let Some(parents) = self.non_lexical_parents.get(&current) {
          for parent in parents {
            if visited.insert(parent.clone()) {
              stack.push(parent.clone());
            }
          }
        }
        if let Some(owner) = DirectoryWatcher::owner(&current)
          && visited.insert(owner.clone())
        {
          stack.push(owner);
        }
      }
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
  dw.has_subdir(&norm)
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
  if (dw.has_forward_parents() || logical_dirs.is_empty())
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
