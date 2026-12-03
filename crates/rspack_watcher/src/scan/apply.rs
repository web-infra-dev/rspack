use std::time::SystemTime;

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::ScannedEvent;
use crate::{
  FsEventKind,
  directory_watcher::DirectoryWatcher,
  time::{ReportedBaseline, mtime_accuracy, mtime_safe_time, mtime_to_millis},
  watcher_manager::normalize_dir_path,
};

pub(super) struct ScannedFileUpdate {
  pub(super) path: InternedPath,
  pub(super) mtime: SystemTime,
  pub(super) initial: bool,
  pub(super) observed: bool,
  pub(super) changed_since: Option<u64>,
  pub(super) is_context_scan: bool,
  pub(super) dedup_aged_files: bool,
}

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
    let already_reported_dir = dw
      .files
      .get(&path)
      .is_some_and(|rec| matches!(rec.reported, ReportedBaseline::Directory(Some(_))));
    let same_dir_mtime = was_known_dir
      && dw.files.get(&path).is_some_and(|rec| {
        matches!(rec.reported, ReportedBaseline::Directory(prev) if prev == mtime && prev.is_some())
      });
    let dir_changed = if initial {
      within_window && !(is_missing_sub && already_reported_dir)
    } else if is_missing_sub && !is_file_sub {
      newly_appeared
    } else if newly_appeared {
      within_window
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

pub(super) fn apply_scanned_file(
  dw: &mut DirectoryWatcher,
  input: ScannedFileUpdate,
  events: &mut Vec<ScannedEvent>,
) {
  let is_file_sub = dw.has_file_sub(&input.path);
  let is_missing_sub = dw.has_missing_sub(&input.path);
  let state_updated = dw.set_file_time(&input.path, input.mtime, !input.observed, true);
  if input.is_context_scan {
    dw.context_files.insert(input.path.clone());
  }

  let accuracy = mtime_accuracy(input.mtime);
  let within_window = input
    .changed_since
    .is_some_and(|since| mtime_safe_time(input.mtime) >= since);

  if is_file_sub {
    let record = dw.files.entry(input.path.clone()).or_default();
    let unchanged_aged = input.dedup_aged_files
      && record.reported == ReportedBaseline::Present(input.mtime)
      && mtime_to_millis(input.mtime).saturating_add(accuracy) < current_time();
    let live_appeared =
      !input.initial && state_updated && record.reported != ReportedBaseline::Present(input.mtime);
    let should_emit = if input.initial {
      within_window && !unchanged_aged
    } else {
      live_appeared || (within_window && state_updated && !unchanged_aged)
    };
    if should_emit {
      record.reported = ReportedBaseline::Present(input.mtime);
      events.push(ScannedEvent {
        path: input.path,
        kind: if live_appeared {
          FsEventKind::Create
        } else {
          FsEventKind::Change
        },
      });
    } else if !matches!(record.reported, ReportedBaseline::Present(_)) {
      record.reported = ReportedBaseline::Present(input.mtime);
    }
  } else if is_missing_sub {
    let should_emit = if input.initial {
      within_window
    } else {
      state_updated
    };
    if should_emit {
      let record = dw.files.entry(input.path.clone()).or_default();
      record.reported = ReportedBaseline::Present(input.mtime);
      events.push(ScannedEvent {
        path: input.path,
        kind: FsEventKind::Create,
      });
    }
  } else {
    let should_emit = if input.initial {
      within_window
    } else {
      state_updated || within_window
    };
    if should_emit {
      events.push(ScannedEvent {
        path: input.path,
        kind: FsEventKind::Change,
      });
    }
  }
}
