use rspack_paths::{InternedPath, InternedPathSet};
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

use crate::{
  TimeInfoEntries, TimeInfoEntry,
  directory_watcher::WatcherSubKind,
  time::{FileTime, ReportedBaseline, disk_mtime, metadata_mtime, mtime_safe_time, path_to_string},
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

/// Single-pass time-info snapshot over `DirectoryWatcher` instances.
/// Acquires each shard once without nesting locks or performing per-file parent lookups.
pub(crate) fn collect_time_info_entries(
  manager: &WatcherManager,
) -> (TimeInfoEntries, TimeInfoEntries) {
  struct DirSummary {
    norm: InternedPath,
    logical_dirs: Vec<InternedPath>,
    exists_on_disk: bool,
    file_exists_on_disk: bool,
    safe_time: u64,
  }

  let dir_count = manager.directories.len();
  let mut file_timestamps = TimeInfoEntries::with_capacity(dir_count * 4);
  let mut dir_summaries: FxHashMap<InternedPath, DirSummary> =
    FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
  let mut dw_safe_times: Vec<(InternedPath, u64)> = Vec::with_capacity(dir_count);
  let mut missing_dir_entries: Vec<InternedPath> = Vec::new();
  let mut non_nested_dirs: Vec<InternedPath> = Vec::new();
  let mut untracked_files: Vec<(InternedPath, InternedPath)> = Vec::new();
  let mut has_absent_summary = false;

  for entry in manager.directories.iter() {
    let dw = entry.value();
    let mut local_safe_time = dw.latest_directory_event_time();

    let mut exported_files = InternedPathSet::default();
    for (path, rec) in &dw.files {
      if let Some(ft) = rec.time {
        let ft = ft.narrowed();
        local_safe_time = local_safe_time.max(ft.safe_time);
        file_timestamps.push((path_to_string(path.as_path()), ft.to_time_info_entry()));
        exported_files.insert(path.clone());
      }
    }

    for (path, subs) in &dw.watchers {
      if path == &dw.path || exported_files.contains(path) {
        continue;
      }
      let has_file = subs.iter().any(|s| s.kind == WatcherSubKind::File);
      let has_missing = subs.iter().any(|s| s.kind == WatcherSubKind::Missing);
      if !has_file && !has_missing {
        continue;
      }
      let norm = normalize_dir_path(path);
      if dw.directories.contains(&norm)
        || dw
          .files
          .get(path)
          .is_some_and(|rec| matches!(rec.reported, ReportedBaseline::Directory(_)))
      {
        missing_dir_entries.push(path.clone());
        continue;
      }
      if has_missing && !has_file {
        file_timestamps.push((path_to_string(path.as_path()), TimeInfoEntry::Null));
      } else {
        untracked_files.push((dw.path.clone(), path.clone()));
      }
    }

    if !dw.nested_watching {
      for subdir in &dw.directories {
        non_nested_dirs.push(subdir.clone());
      }
    }

    if local_safe_time > 0 {
      dw_safe_times.push((dw.path.clone(), local_safe_time));
    }

    if dw.is_active_directory() {
      let mut logical_dirs = dw.logical_directories();
      if manager.follow_symlinks {
        logical_dirs.retain(|logical| normalize_dir_path(logical) == dw.path);
      }
      if (dw.parent_context.is_some() || logical_dirs.is_empty())
        && !logical_dirs.contains(&dw.path)
      {
        logical_dirs.push(dw.path.clone());
      }
      if !dw.exists_on_disk {
        has_absent_summary = true;
      }
      dir_summaries.insert(
        dw.path.clone(),
        DirSummary {
          norm: dw.path.clone(),
          logical_dirs,
          exists_on_disk: dw.exists_on_disk,
          file_exists_on_disk: false,
          safe_time: local_safe_time,
        },
      );
    }
  }

  for (dw_path, path) in untracked_files {
    let info = disk_mtime(&path)
      .map(FileTime::initial)
      .map_or(TimeInfoEntry::Null, |ft| {
        if ft.safe_time > 0 {
          dw_safe_times.push((dw_path, ft.safe_time));
        }
        ft.to_time_info_entry()
      });
    file_timestamps.push((path_to_string(path.as_path()), info));
  }

  if has_absent_summary {
    for summary in dir_summaries.values_mut() {
      if !summary.exists_on_disk {
        let os_path = os_dir_path(&summary.norm);
        match std::fs::metadata(&os_path) {
          Ok(meta) if meta.is_dir() => {
            if let Some(mtime) = metadata_mtime(&meta) {
              summary.exists_on_disk = true;
              summary.safe_time = summary.safe_time.max(mtime_safe_time(mtime));
              if summary.safe_time > 0 {
                dw_safe_times.push((summary.norm.clone(), summary.safe_time));
              }
            }
          }
          Ok(_) => {
            summary.file_exists_on_disk = true;
          }
          Err(_) => {
            summary.file_exists_on_disk = std::fs::symlink_metadata(&os_path).is_ok();
          }
        }
      }
    }
  }

  let mut seen_existence_dirs = InternedPathSet::default();
  for path in missing_dir_entries {
    let norm = normalize_dir_path(&path);
    let suppress = dir_summaries.get(&norm).is_some_and(|summary| {
      (manager.follow_symlinks || summary.logical_dirs.contains(&path))
        && !summary.file_exists_on_disk
    });
    if !suppress && seen_existence_dirs.insert(path.clone()) {
      file_timestamps.push((
        path_to_string(path.as_path()),
        TimeInfoEntry::ExistenceOnlyTimeEntry,
      ));
    }
  }

  for subdir in non_nested_dirs {
    if !dir_summaries.contains_key(&subdir) && seen_existence_dirs.insert(subdir.clone()) {
      file_timestamps.push((
        path_to_string(subdir.as_path()),
        TimeInfoEntry::ExistenceOnlyTimeEntry,
      ));
    }
  }

  for (dw_path, safe_time) in dw_safe_times {
    for ancestor in dw_path.ancestors() {
      let norm = normalize_dir_path(&InternedPath::from(ancestor));
      if let Some(summary) = dir_summaries.get_mut(&norm)
        && summary.exists_on_disk
      {
        summary.safe_time = summary.safe_time.max(safe_time);
      }
    }
  }

  let present_file_names: FxHashSet<String> = if dir_summaries
    .values()
    .any(|s| !s.exists_on_disk && s.file_exists_on_disk)
  {
    file_timestamps
      .iter()
      .filter(|(_, entry)| !matches!(entry, TimeInfoEntry::Null))
      .map(|(name, _)| name.clone())
      .collect()
  } else {
    FxHashSet::default()
  };

  let mut directory_timestamps = TimeInfoEntries::with_capacity(dir_summaries.len());
  for summary in dir_summaries.into_values() {
    for logical in summary.logical_dirs {
      let name = path_to_string(logical.as_path());
      if summary.exists_on_disk {
        file_timestamps.push((name.clone(), TimeInfoEntry::ExistenceOnlyTimeEntry));
        directory_timestamps.push((
          name,
          TimeInfoEntry::OnlySafeTimeEntry {
            safe_time: summary.safe_time,
          },
        ));
      } else {
        if !(summary.file_exists_on_disk && present_file_names.contains(&name)) {
          file_timestamps.push((name.clone(), TimeInfoEntry::Null));
        }
        directory_timestamps.push((name, TimeInfoEntry::Null));
      }
    }
  }

  (file_timestamps, directory_timestamps)
}
