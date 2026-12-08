use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathSet};

use super::associations::{collect_ancestor_association, push_unique_event, push_unique_raw};
use crate::{
  EventBatch, FsEvent, FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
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
  let mut direct_logical_deps = Vec::new();

  if let Some(owner_dir) = owner {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.directories.contains(norm);
      was_file =
        dw.context_files.contains(path) || dw.files.get(path).is_some_and(|rec| rec.time.is_some());
      let is_file_or_missing = dw.has_file_or_missing_sub(path);
      direct_logical_deps = if initial_missing {
        dw.initial_missing_logical_paths(path)
      } else {
        dw.file_or_missing_logical_paths(path, true, true)
      };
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
  let mut raw: EventBatch = Vec::new();
  let mut explicit_dir_deps = InternedPathSet::default();
  let mut direct_file_deps = InternedPathSet::default();

  let parent_missing_logicals = if initial_missing {
    manager.parent_missing_logical_paths(norm)
  } else {
    InternedPathSet::default()
  };

  if let Some(dw) = manager.directories.get(norm)
    && dw.has_explicit_directory_sub()
  {
    for logical in dw.logical_directories() {
      if initial_missing && parent_missing_logicals.contains(&normalize_dir_path(&logical)) {
        continue;
      }
      explicit_dir_deps.insert(logical.clone());
      push_unique_event(&mut associated, logical.clone(), FsEventKind::Remove);
      push_unique_raw(&mut raw, logical, FsEventKind::Remove);
    }
  }
  for logical in direct_logical_deps {
    direct_file_deps.insert(logical.clone());
    push_unique_event(&mut associated, logical.clone(), FsEventKind::Remove);
    push_unique_raw(&mut raw, logical, FsEventKind::Remove);
  }

  let mut file_or_missing_deps = direct_file_deps.clone();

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
          path,
          FsEventKind::Remove,
          None,
          &mut associated,
          None,
          Some(&mut file_or_missing_deps),
        );
        continue;
      }
    }

    collect_ancestor_association(
      manager,
      &ancestor,
      path,
      FsEventKind::Change,
      Some(now),
      &mut associated,
      None,
      None,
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
  if context_removal.is_some() {
    associated.retain_mut(|(dep, dep_kind)| {
      if *dep_kind == FsEventKind::Remove
        && !file_or_missing_deps.contains(dep)
        && !(explicit_dir_deps.contains(dep) && normalize_dir_path(dep) != *norm)
      {
        *dep_kind = FsEventKind::Change;
        return normalize_dir_path(dep) != *norm;
      }
      true
    });
    raw.retain(|ev| {
      direct_file_deps.contains(&ev.path)
        || !explicit_dir_deps.contains(&ev.path)
        || normalize_dir_path(&ev.path) != *norm
    });
  }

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
