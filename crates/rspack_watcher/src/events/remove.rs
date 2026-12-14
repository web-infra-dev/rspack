use std::sync::{Arc, Mutex};

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  EventTarget,
  associations::{UniqueEvents, record_ancestor_change, record_ancestor_removal},
  recover::{RecoveryAccumulator, arm_removed_dir_recovery},
};
use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  disk_watcher::DiskWatcher,
  paths::LogicalPath,
  watcher_manager::{WatcherManager, normalize_dir_path, os_dir_path},
};

#[derive(Clone, Copy)]
pub(super) struct RemoveOptions {
  pub(super) initial_missing: bool,
  pub(super) is_scan: bool,
  pub(super) now: u64,
}

#[derive(Default)]
struct RemoveAccumulator {
  associated: UniqueEvents,
  raw: UniqueEvents,
  explicit_dir_deps: InternedPathSet,
  direct_file_deps: InternedPathSet,
  file_or_missing_deps: InternedPathSet,
}

impl RemoveAccumulator {
  fn collect_direct(
    manager: &WatcherManager,
    target: &EventTarget<'_>,
    direct_logical_deps: Vec<LogicalPath>,
    initial_missing: bool,
  ) -> Self {
    let mut acc = Self::default();
    let parent_missing_logicals = if initial_missing {
      manager.parent_missing_logical_paths(&target.norm)
    } else {
      InternedPathSet::default()
    };

    if let Some(dw) = manager.directories.get(&target.norm)
      && dw.has_explicit_directory_sub()
    {
      for logical in dw.logical_directories() {
        if initial_missing && parent_missing_logicals.contains(&logical.normalized_dir()) {
          continue;
        }
        let logical = logical.into_interned();
        acc.explicit_dir_deps.insert(logical.clone());
        acc.associated.push(logical.clone(), FsEventKind::Remove);
        acc.raw.push(logical, FsEventKind::Remove);
      }
    }

    for logical in direct_logical_deps {
      let logical = logical.into_interned();
      acc.direct_file_deps.insert(logical.clone());
      acc.associated.push(logical.clone(), FsEventKind::Remove);
      acc.raw.push(logical, FsEventKind::Remove);
    }

    acc.file_or_missing_deps = acc.direct_file_deps.clone();
    acc
  }

  fn into_resolved(
    mut self,
    target: &EventTarget<'_>,
    initial_missing: bool,
    recovery: RecoveryAccumulator,
  ) -> Option<ResolvedEvents> {
    let context_removal = (!initial_missing
      && self.associated.any(|dep| {
        dep.kind == FsEventKind::Change && normalize_dir_path(&dep.path) != target.norm
      }))
    .then(|| target.path.clone());
    if context_removal.is_some() {
      self.associated.retain_mut(|dep| {
        if dep.kind == FsEventKind::Remove
          && !self.file_or_missing_deps.contains(&dep.path)
          && !(self.explicit_dir_deps.contains(&dep.path)
            && normalize_dir_path(&dep.path) != target.norm)
        {
          dep.kind = FsEventKind::Change;
          return normalize_dir_path(&dep.path) != target.norm;
        }
        true
      });
      self.raw.retain(|ev| {
        self.direct_file_deps.contains(&ev.path)
          || !self.explicit_dir_deps.contains(&ev.path)
          || normalize_dir_path(&ev.path) != target.norm
      });
    }

    let mut dependencies = self.associated.into_vec();
    dependencies.extend(recovery.dependencies);
    let recovered = recovery.recovered.into_vec();

    (!dependencies.is_empty() || !recovered.is_empty()).then(|| ResolvedEvents {
      dependencies,
      raw: self.raw.into_vec(),
      recovered,
      context_removal,
    })
  }
}

pub(super) async fn handle_remove_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  target: &EventTarget<'_>,
  disk_watcher: Option<&Arc<Mutex<DiskWatcher>>>,
  options: RemoveOptions,
) -> Option<ResolvedEvents> {
  let mut retained_dirs = Vec::new();
  let direct_logical_deps = clear_removed_target(manager, target, options, &mut retained_dirs);
  let mut acc = RemoveAccumulator::collect_direct(
    manager,
    target,
    direct_logical_deps,
    options.initial_missing,
  );
  let surviving_ancestor = propagate_removed_ancestors(
    manager,
    analyzer,
    target,
    options.now,
    &mut acc,
    &mut retained_dirs,
  );
  let mut recovery = RecoveryAccumulator::default();
  if !retained_dirs.is_empty() && disk_watcher.is_some() {
    let base = surviving_ancestor.as_ref().unwrap_or(&target.norm);
    arm_removed_dir_recovery(
      manager,
      base,
      retained_dirs,
      options.is_scan,
      disk_watcher,
      &mut recovery,
    )
    .await;
  }

  if options.is_scan {
    analyzer.invalidate_path(target.path);
    for dep in acc.associated.iter() {
      analyzer.invalidate_path(&dep.path);
    }
  }

  acc.into_resolved(target, options.initial_missing, recovery)
}

fn clear_removed_target(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  options: RemoveOptions,
  retained_dirs: &mut Vec<InternedPath>,
) -> Vec<LogicalPath> {
  let mut was_file = false;
  let mut was_dir = false;
  let mut direct_logical_deps = Vec::new();

  if let Some(owner_dir) = target.owner.as_ref() {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.directories.contains(&target.norm);
      was_file = dw.context_files.contains(target.path)
        || dw
          .files
          .get(target.path)
          .is_some_and(|rec| rec.time.is_some());
      let is_file_or_missing = dw.entry_subscribers().has_file_or_missing(target.path);
      direct_logical_deps = if options.initial_missing {
        dw.entry_subscribers()
          .initial_missing_logical_paths(target.path)
      } else {
        dw.entry_subscribers()
          .file_or_missing_logical_paths(target.path, true, true)
      };
      dw.set_missing(target.path, options.initial_missing);
      if !options.is_scan {
        dw.scan_mut().record_live_update(target.path);
        dw.scan_mut().record_live_update(&target.norm);
      }
      if is_file_or_missing {
        dw.mark_reported_absent(target.path);
      }
      if !options.is_scan {
        dw.mark_watch_event(options.now);
      }
    });
  }

  if was_dir || manager.directories.contains_key(&target.norm) {
    retained_dirs.extend(manager.handle_directory_removed(&target.norm));
  }

  // If an unwatched ancestor directory moved away (e.g. `parent` moved while
  // only `parent/ctx` is watched), sweep descendant DWs cleanly.
  if !was_file && manager.has_descendant_dw(&target.norm) {
    let affected_dws: Vec<InternedPath> = manager
      .directories
      .iter()
      .filter(|entry| {
        let key = entry.key();
        *key != target.norm && key.starts_with(&target.norm)
      })
      .map(|entry| entry.key().clone())
      .collect();
    for dw_key in affected_dws {
      retained_dirs.extend(manager.handle_directory_removed(&dw_key));
    }
  }

  direct_logical_deps
}

/// Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
/// the first existing ancestor (then switch to pure in-memory propagation).
fn propagate_removed_ancestors(
  manager: &WatcherManager,
  analyzer: &RecommendedAnalyzer,
  target: &EventTarget<'_>,
  now: u64,
  acc: &mut RemoveAccumulator,
  retained_dirs: &mut Vec<InternedPath>,
) -> Option<InternedPath> {
  let mut checking_disk = true;
  let mut surviving_ancestor = None;
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if checking_disk {
      if os_dir_path(&ancestor).exists() {
        checking_disk = false;
        surviving_ancestor = Some(ancestor.clone());
      } else {
        analyzer.invalidate_path(&ancestor);
        retained_dirs.extend(manager.handle_directory_removed(&ancestor));
        record_ancestor_removal(
          manager,
          &ancestor,
          &mut acc.associated,
          &mut acc.file_or_missing_deps,
        );
        continue;
      }
    }

    record_ancestor_change(manager, &ancestor, Some(now), &mut acc.associated);
  }
  surviving_ancestor
}
