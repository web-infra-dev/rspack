use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::ScannedEvent;
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::{ReportedBaseline, mtime_accuracy, mtime_safe_time},
  watcher_manager::normalize_dir_path,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_scanned_directory(
  dw: &mut DirectoryWatcher,
  path: InternedPath,
  birthtime: SystemTime,
  mtime: Option<SystemTime>,
  initial: bool,
  changed_since: Option<u64>,
  is_context_scan: bool,
  events: &mut Vec<ScannedEvent>,
) -> bool {
  let is_file_sub = dw.has_file_sub(&path);
  let is_missing_sub = dw.has_missing_sub(&path);
  if let Some(m) = mtime {
    mtime_accuracy(m);
  } else {
    mtime_accuracy(birthtime);
  }

  let effective_time = if is_file_sub || is_missing_sub {
    mtime.map_or(birthtime, |m| m.max(birthtime))
  } else {
    birthtime
  };
  let within_window = changed_since.is_some_and(|since| mtime_safe_time(effective_time) >= since);

  if is_context_scan {
    let subdir_norm = normalize_dir_path(&path);
    let was_known_dir = dw.directories.contains(&subdir_norm);
    let newly_appeared = !was_known_dir;
    let same_dir_mtime = was_known_dir
      && dw.files.get(&path).is_some_and(|rec| {
        matches!(rec.reported, ReportedBaseline::Directory(prev) if prev == mtime && prev.is_some())
      });
    let dir_changed = if initial {
      within_window
    } else if is_missing_sub && !is_file_sub {
      newly_appeared
    } else if newly_appeared {
      true
    } else {
      within_window && !same_dir_mtime
    };
    let baseline_mtime = if dir_changed { mtime } else { None };
    let added = dw.set_directory(&subdir_norm, birthtime, baseline_mtime, initial);
    if dir_changed {
      let kind = if is_missing_sub && !is_file_sub {
        FsEventKind::Create
      } else {
        FsEventKind::Change
      };
      events.push(ScannedEvent { path, kind });
    }
    added
  } else {
    let prev_reported = dw.files.get(&path).map(|r| r.reported);
    let was_known_dir = matches!(prev_reported, Some(ReportedBaseline::Directory(_)));
    let already_reported_dir = matches!(prev_reported, Some(ReportedBaseline::Directory(Some(_))));
    let dir_changed =
      !already_reported_dir && (within_window || (!initial && !was_known_dir && is_missing_sub));
    let record = dw.files.entry(path.clone()).or_default();
    let dir_mtime = match record.reported {
      ReportedBaseline::Directory(existing) => existing.or(if dir_changed { mtime } else { None }),
      _ if dir_changed => mtime,
      _ => None,
    };
    record.reported = ReportedBaseline::Directory(dir_mtime);
    record.time = None;
    if dir_changed {
      if is_missing_sub {
        events.push(ScannedEvent {
          path,
          kind: FsEventKind::Create,
        });
      } else if is_file_sub {
        events.push(ScannedEvent {
          path,
          kind: FsEventKind::Change,
        });
      }
    }
    false
  }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_scanned_file(
  dw: &mut DirectoryWatcher,
  path: InternedPath,
  mtime: SystemTime,
  initial: bool,
  observed: bool,
  changed_since: Option<u64>,
  is_context_scan: bool,
  events: &mut Vec<ScannedEvent>,
) {
  let is_file_sub = dw.has_file_sub(&path);
  let is_missing_sub = dw.has_missing_sub(&path);
  let prev_reported = dw.files.get(&path).map(|rec| rec.reported);
  let state_updated = dw.set_file_time(&path, mtime, !observed, true);
  if is_context_scan {
    dw.context_files.insert(path.clone());
  }

  let safe_time = dw
    .files
    .get(&path)
    .and_then(|rec| rec.time)
    .map_or_else(|| mtime_safe_time(mtime), |time| time.narrowed().safe_time);
  let should_emit = if initial {
    changed_since.is_some_and(|since| safe_time >= since)
  } else {
    state_updated
  };

  if should_emit {
    let newly_present_file =
      !initial && is_file_sub && !matches!(prev_reported, Some(ReportedBaseline::Present(_)));
    let kind = if (is_missing_sub && !is_file_sub) || newly_present_file {
      FsEventKind::Create
    } else {
      FsEventKind::Change
    };
    if is_file_sub || is_missing_sub {
      dw.files.entry(path.clone()).or_default().reported = ReportedBaseline::Present(mtime);
    }
    events.push(ScannedEvent { path, kind });
  } else if is_file_sub
    && let Some(record) = dw.files.get_mut(&path)
    && !matches!(record.reported, ReportedBaseline::Present(_))
  {
    record.reported = ReportedBaseline::Present(mtime);
  }
}
