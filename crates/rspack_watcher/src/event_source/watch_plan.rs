use notify::RecursiveMode;
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;

use super::common::NativeWatchEntry;
use crate::{graph::OsWatchId, paths::os_dir_path};

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
fn is_notify_error_missing(err: &notify::Error) -> bool {
  matches!(err.kind, notify::ErrorKind::PathNotFound)
    || matches!(
      &err.kind,
      notify::ErrorKind::Io(io_err)
        if matches!(
          io_err.kind(),
          std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        )
    )
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn is_notify_dir_gone(entry: &NativeWatchEntry, err: &notify::Error) -> bool {
  is_notify_error_missing(err) || !os_dir_path(&entry.logical_path).is_dir()
}

#[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
pub(crate) trait WatchPlanOps {
  type Error;
  fn watch(&mut self, path: &InternedPath, mode: RecursiveMode) -> Result<(), Self::Error>;
  fn unwatch(&mut self, path: &InternedPath);
  fn is_dir_gone(&self, entry: &NativeWatchEntry, err: &Self::Error) -> bool;
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn covering_recursive_watch(
  active_os_watches: &InternedPathMap<RecursiveMode>,
  target: &InternedPath,
) -> Option<InternedPath> {
  active_os_watches
    .iter()
    .filter(|(path, mode)| {
      **mode == RecursiveMode::Recursive
        && (*path == target || target.as_path().starts_with(path.as_path()))
    })
    .max_by_key(|(path, _)| path.as_str().len())
    .map(|(path, _)| path.clone())
}

/// Applies `desired` to `active_os_watches` in four deterministic phases so
/// scope transitions never leave an unwatched gap:
/// 1. Install or upgrade desired `Recursive` watches.
/// 2. Install new `NonRecursive` watches (paths not currently `Recursive`),
///    while any existing `Recursive` ancestor is still active as fallback.
/// 3. Downgrade `Recursive -> NonRecursive` only if no failing descendant in
///    phases 1–2 requested retaining that ancestor as `Recursive`.
/// 4. Unwatch stale paths not kept by phases 1–3.
#[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
pub(crate) fn apply_watch_plan<O: WatchPlanOps>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops: &mut O,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &O::Error, bool),
) -> bool {
  let mut kept_paths = InternedPathSet::default();
  let mut retain_as_recursive = InternedPathSet::default();
  let mut retained_fallback = false;

  let mut desired_recursive: Vec<&InternedPath> = Vec::new();
  let mut new_non_recursive: Vec<&InternedPath> = Vec::new();
  let mut downgrade_non_recursive: Vec<&InternedPath> = Vec::new();

  for (path, (mode, _)) in desired {
    match (active_os_watches.get(path), *mode) {
      (Some(current), target) if *current == target => {
        kept_paths.insert(path.clone());
      }
      (_, RecursiveMode::Recursive) => {
        desired_recursive.push(path);
      }
      (Some(RecursiveMode::Recursive), RecursiveMode::NonRecursive) => {
        downgrade_non_recursive.push(path);
      }
      (_, RecursiveMode::NonRecursive) => {
        new_non_recursive.push(path);
      }
    }
  }
  desired_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  new_non_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  downgrade_non_recursive.sort_by(|a, b| a.as_str().cmp(b.as_str()));

  // Phase 1: Install or upgrade desired Recursive watches.
  for path in desired_recursive {
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::Recursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::Recursive);
        kept_paths.insert(path.clone());
      }
      Err(err) => {
        let mut retained_recursive: Vec<InternedPath> = Vec::new();
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let target = &entry.watch_path;
          if active_os_watches.get(target) == Some(&RecursiveMode::Recursive)
            && !retained_recursive.contains(target)
          {
            kept_paths.insert(target.clone());
            retain_as_recursive.insert(target.clone());
            retained_recursive.push(target.clone());
          }
        }
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let target = &entry.watch_path;
          if retained_recursive
            .iter()
            .any(|rec| target == rec || target.as_path().starts_with(rec.as_path()))
          {
            continue;
          }
          if target == path && ops.is_dir_gone(entry, &err) {
            on_watch_error(entry, &err, true);
            continue;
          }
          if active_os_watches.get(target) == Some(&RecursiveMode::NonRecursive) {
            kept_paths.insert(target.clone());
            continue;
          }
          if let Err(fallback_err) = ops.watch(target, RecursiveMode::NonRecursive) {
            let gone = ops.is_dir_gone(entry, &fallback_err);
            if !gone && let Some(covering) = covering_recursive_watch(active_os_watches, target) {
              kept_paths.insert(covering.clone());
              retain_as_recursive.insert(covering);
              retained_fallback = true;
            } else {
              on_watch_error(entry, &fallback_err, gone);
            }
          } else {
            active_os_watches.insert(target.clone(), RecursiveMode::NonRecursive);
            kept_paths.insert(target.clone());
          }
        }
      }
    }
  }

  // Phase 2: Install new NonRecursive watches before downgrading any Recursive ancestor.
  for path in new_non_recursive {
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::NonRecursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::NonRecursive);
        kept_paths.insert(path.clone());
      }
      Err(err) => {
        let covering = covering_recursive_watch(active_os_watches, path);
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let gone = ops.is_dir_gone(entry, &err);
          if !gone && let Some(covering) = &covering {
            kept_paths.insert(covering.clone());
            retain_as_recursive.insert(covering.clone());
            retained_fallback = true;
          } else {
            on_watch_error(entry, &err, gone);
          }
        }
      }
    }
  }

  // Phase 3: Downgrade Recursive -> NonRecursive once all child watches are in place.
  for path in downgrade_non_recursive {
    if retain_as_recursive.contains(path) {
      kept_paths.insert(path.clone());
      retained_fallback = true;
      continue;
    }
    let (_, member_ids) = &desired[path];
    match ops.watch(path, RecursiveMode::NonRecursive) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), RecursiveMode::NonRecursive);
        kept_paths.insert(path.clone());
      }
      Err(err) => {
        // `path` is still active as Recursive in `active_os_watches`.
        for id in member_ids {
          let Some(entry) = watches.get(*id) else {
            continue;
          };
          let gone = ops.is_dir_gone(entry, &err);
          if !gone {
            kept_paths.insert(path.clone());
            retained_fallback = true;
          } else {
            on_watch_error(entry, &err, true);
          }
        }
      }
    }
  }

  // Phase 4: Remove stale OS watches that are no longer needed.
  let mut stale_paths: Vec<InternedPath> = active_os_watches
    .keys()
    .filter(|path| !kept_paths.contains(*path))
    .cloned()
    .collect();
  stale_paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
  for path in stale_paths {
    active_os_watches.remove(&path);
    ops.unwatch(&path);
  }
  retained_fallback
}
