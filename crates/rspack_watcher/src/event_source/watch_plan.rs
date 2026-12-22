use notify::RecursiveMode;
use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use slotmap::SlotMap;
#[cfg(feature = "testing")]
use smallvec::SmallVec;

use super::common::NativeWatchEntry;
use crate::{graph::OsWatchId, paths::os_dir_path};

#[cfg(feature = "testing")]
pub(crate) fn install_parent_watches<E>(
  watched_refcounts: &mut InternedPathMap<usize>,
  parent_watches: &[InternedPath],
  mut watch_dir: impl FnMut(&InternedPath) -> Result<(), E>,
) -> SmallVec<[InternedPath; 1]> {
  let mut installed = SmallVec::new();
  for parent in parent_watches {
    if let Some(p_count) = watched_refcounts.get_mut(parent) {
      *p_count += 1;
      installed.push(parent.clone());
    } else if watch_dir(parent).is_ok() {
      watched_refcounts.insert(parent.clone(), 1);
      installed.push(parent.clone());
    }
  }
  installed
}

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
    .find(|(path, mode)| {
      **mode == RecursiveMode::Recursive
        && (*path == target || target.as_path().starts_with(path.as_path()))
    })
    .map(|(path, _)| path.clone())
}

#[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
pub(crate) fn apply_watch_plan<O: WatchPlanOps>(
  active_os_watches: &mut InternedPathMap<RecursiveMode>,
  desired: &InternedPathMap<(RecursiveMode, Vec<OsWatchId>)>,
  watches: &SlotMap<OsWatchId, NativeWatchEntry>,
  ops: &mut O,
  mut on_watch_error: impl FnMut(&NativeWatchEntry, &O::Error, bool),
) -> bool {
  let mut kept_paths = InternedPathSet::default();
  let mut retained_fallback = false;

  // Install or replace desired watches before removing stale ones so switching
  // scope never leaves an unwatched gap; notify 9 replaces modes atomically.
  for (path, (mode, member_ids)) in desired {
    if active_os_watches.get(path) == Some(mode) {
      kept_paths.insert(path.clone());
      continue;
    }
    match ops.watch(path, *mode) {
      Ok(()) => {
        active_os_watches.insert(path.clone(), *mode);
        kept_paths.insert(path.clone());
      }
      Err(err) => {
        if *mode == RecursiveMode::Recursive {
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
                kept_paths.insert(covering);
                retained_fallback = true;
              } else {
                on_watch_error(entry, &fallback_err, gone);
              }
            } else {
              active_os_watches.insert(target.clone(), RecursiveMode::NonRecursive);
              kept_paths.insert(target.clone());
            }
          }
        } else {
          let covering = covering_recursive_watch(active_os_watches, path);
          for id in member_ids {
            let Some(entry) = watches.get(*id) else {
              continue;
            };
            let gone = ops.is_dir_gone(entry, &err);
            if !gone && let Some(covering) = &covering {
              kept_paths.insert(covering.clone());
              retained_fallback = true;
            } else {
              on_watch_error(entry, &err, gone);
            }
          }
        }
      }
    }
  }

  let stale_paths: Vec<InternedPath> = active_os_watches
    .keys()
    .filter(|path| !kept_paths.contains(*path))
    .cloned()
    .collect();
  for path in stale_paths {
    active_os_watches.remove(&path);
    ops.unwatch(&path);
  }
  retained_fallback
}
