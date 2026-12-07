use std::sync::Arc;

use rspack_paths::InternedPath;

use super::associations::collect_ancestor_association;
use crate::{
  FsEvent, FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  time::ReportedBaseline,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_remove_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  path: &InternedPath,
  norm: &InternedPath,
  owner: Option<&InternedPath>,
  initial_missing: bool,
  is_scan: bool,
  now: u64,
) -> Option<ResolvedEvents> {
  let mut was_file = false;
  let mut was_dir = false;
  let mut is_file_or_missing = false;

  if let Some(owner_dir) = owner {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.directories.contains(norm);
      was_file =
        dw.context_files.contains(path) || dw.files.get(path).is_some_and(|rec| rec.time.is_some());
      is_file_or_missing = dw.has_file_or_missing_sub(path);
      dw.set_missing(path, initial_missing);
      if !is_scan {
        dw.record_live_update(path);
        dw.record_live_update(norm);
      }
      if is_file_or_missing {
        let record = dw.files.entry(path.clone()).or_default();
        record.time = None;
        record.reported = ReportedBaseline::Absent;
      }
      if !is_scan {
        dw.last_watch_event = dw.last_watch_event.max(now);
      }
    });
  }

  if was_dir || manager.directories.contains_key(norm) {
    manager.handle_directory_removed(norm);
  }

  // If an unwatched ancestor directory moved away (e.g. `parent` moved while
  // only `parent/ctx` is watched), sweep descendant DWs cleanly.
  if !was_file && manager.has_descendant_dw(norm) {
    let affected_dws: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let key = entry.key();
        key != norm && key.starts_with(norm)
      })
      .map(|entry| entry.key().clone())
      .collect();
    for dw_key in affected_dws {
      manager.handle_directory_removed(&dw_key);
    }
  }

  let mut associated = Vec::new();
  if let Some(dw) = manager.directories.get(norm)
    && dw.has_explicit_directory_sub()
  {
    for logical in dw.logical_directories() {
      associated.push((logical, FsEventKind::Remove));
    }
  }
  if is_file_or_missing && !associated.iter().any(|(existing, _)| existing == path) {
    associated.push((path.clone(), FsEventKind::Remove));
  }

  // Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
  // the first existing ancestor (then switch to pure in-memory propagation).
  let mut checking_disk = true;
  for ancestor_path in path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if checking_disk {
      if os_dir_path(&ancestor).exists() {
        checking_disk = false;
      } else {
        analyzer.invalidate_path(&ancestor);
        manager.handle_directory_removed(&ancestor);
        collect_ancestor_association(
          manager,
          &ancestor,
          FsEventKind::Remove,
          None,
          &mut associated,
        );
        continue;
      }
    }

    collect_ancestor_association(
      manager,
      &ancestor,
      FsEventKind::Change,
      Some(now),
      &mut associated,
    );
  }

  if is_scan {
    analyzer.invalidate_path(path);
    for (dep_path, _) in &associated {
      analyzer.invalidate_path(dep_path);
    }
  }

  let context_removal = (!initial_missing
    && associated
      .iter()
      .any(|(dep, dep_kind)| *dep_kind == FsEventKind::Change && normalize_dir_path(dep) != *norm))
  .then(|| path.clone());
  let context_only_removal = context_removal.is_some() && !is_file_or_missing;
  if context_removal.is_some() {
    associated.retain_mut(|(dep, dep_kind)| {
      let dep_is_file = DirectoryWatcher::owner(dep)
        .and_then(|o| manager.directories.get(&o))
        .is_some_and(|dw| dw.has_file_or_missing_sub(dep));
      if *dep_kind == FsEventKind::Remove && !dep_is_file {
        *dep_kind = FsEventKind::Change;
        return normalize_dir_path(dep) != *norm;
      }
      true
    });
  }

  let raw = (!associated.is_empty() && !context_only_removal).then(|| FsEvent {
    path: path.clone(),
    kind: FsEventKind::Remove,
  });

  (!associated.is_empty()).then(|| ResolvedEvents {
    dependencies: associated
      .into_iter()
      .map(|(dep_path, dep_kind)| FsEvent {
        path: dep_path,
        kind: dep_kind,
      })
      .collect(),
    raw,
    recovered: Vec::new(),
    context_removal,
  })
}
