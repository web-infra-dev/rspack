use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{EventTarget, associations::UniqueEvents};
use crate::{
  FsEventKind, ResolvedEvents, SymlinkWatchTarget,
  analyzer::{Analyzer, RecommendedAnalyzer},
  paths::LogicalPath,
  router::DeliveryRole,
  time::ReportedBaseline,
  watcher_manager::{WatcherManager, nearest_existing_dir, normalize_dir_path, os_dir_path},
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
    manager
      .router()
      .deliver_direct_directory_removal(&target.norm, initial_missing, |delivery| {
        let logical = delivery.logical.into_interned();
        acc.explicit_dir_deps.insert(logical.clone());
        acc.associated.push(logical.clone(), delivery.kind);
        acc.raw.push(logical, delivery.kind);
      });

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

    (!self.associated.is_empty()).then(|| ResolvedEvents {
      dependencies: self.associated.into_vec(),
      raw: self.raw.into_vec(),
      recovered: Vec::new(),
      context_removal,
    })
  }
}

pub(super) struct RemoveOutcome {
  pub(super) resolved: Option<ResolvedEvents>,
  pub(super) symlink_watch_targets: Vec<SymlinkWatchTarget>,
}

pub(super) fn handle_remove_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  target: &EventTarget<'_>,
  options: RemoveOptions,
) -> RemoveOutcome {
  let (direct_logical_deps, removed_forward_parents, mut symlink_watch_targets) =
    clear_removed_target(manager, target, options);
  let mut acc = RemoveAccumulator::collect_direct(
    manager,
    target,
    direct_logical_deps,
    options.initial_missing,
  );
  propagate_removed_ancestors(
    manager,
    analyzer,
    target,
    options.now,
    removed_forward_parents,
    &mut symlink_watch_targets,
    &mut acc,
  );

  if options.is_scan {
    analyzer.invalidate_path(target.path);
    for dep in acc.associated.iter() {
      analyzer.invalidate_path(&dep.path);
    }
  }

  RemoveOutcome {
    resolved: acc.into_resolved(target, options.initial_missing),
    symlink_watch_targets,
  }
}

fn clear_removed_target(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  options: RemoveOptions,
) -> (Vec<LogicalPath>, Vec<InternedPath>, Vec<SymlinkWatchTarget>) {
  let mut was_file = false;
  let mut was_dir = false;
  let mut direct_logical_deps = Vec::new();
  let mut removed_forward_parents = Vec::new();
  let mut symlink_watch_targets = Vec::new();

  let mut removed_symlink_target = None;
  if let Some(owner_dir) = target.owner.as_ref() {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.has_subdir(&target.norm);
      was_file = dw.context_files.contains(target.path)
        || dw
          .files
          .get(target.path)
          .is_some_and(|rec| rec.time.is_some());
      let is_file_or_missing = dw
        .routes()
        .entry_subscribers()
        .has_file_or_missing(target.path);
      direct_logical_deps = if options.initial_missing {
        dw.routes()
          .entry_subscribers()
          .initial_missing_logical_paths(target.path)
      } else {
        dw.routes()
          .entry_subscribers()
          .file_or_missing_logical_paths(target.path, true, true)
      };
      dw.routes().for_each_entry_forward(target.path, |parent| {
        removed_forward_parents.push(parent.clone());
      });
      removed_symlink_target = dw.routes_mut().remove_outgoing_symlink(target.path);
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
    if let Some(old_target) = removed_symlink_target {
      manager.detach_outgoing_symlink_target(owner_dir.clone(), old_target);
    }
  }

  if was_dir || manager.directories.contains_key(&target.norm) {
    collect_removed_dir_subscribers(
      manager,
      &target.norm,
      options.initial_missing,
      &mut direct_logical_deps,
      &mut removed_forward_parents,
    );
    symlink_watch_targets.extend(manager.handle_directory_removed(&target.norm));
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
      collect_removed_dir_subscribers(
        manager,
        &dw_key,
        options.initial_missing,
        &mut direct_logical_deps,
        &mut removed_forward_parents,
      );
      symlink_watch_targets.extend(manager.handle_directory_removed(&dw_key));
    }
  }

  // If an ancestor of a currently-dangling symlink target was also removed,
  // re-arm a watch on the new nearest existing ancestor so recovery still fires.
  if !options.is_scan && manager.has_dangling_symlink_at_or_below(&target.norm) {
    for (dangling_target, _) in manager.collect_dangling_symlinks_at_or_below(&target.norm) {
      if let Some(ancestor) = nearest_existing_dir(&dangling_target) {
        symlink_watch_targets.push(SymlinkWatchTarget::DanglingAncestor(ancestor));
      }
    }
  }

  (
    direct_logical_deps,
    removed_forward_parents,
    symlink_watch_targets,
  )
}

fn collect_removed_dir_subscribers(
  manager: &WatcherManager,
  removed_dir: &InternedPath,
  initial_missing: bool,
  direct_logical_deps: &mut Vec<LogicalPath>,
  bubbled_seeds: &mut Vec<InternedPath>,
) {
  if let Some(mut dw) = manager.directories.get_mut(removed_dir) {
    dw.routes()
      .for_each_non_lexical_forward_parent(removed_dir, |parent| {
        bubbled_seeds.push(parent.clone());
      });
    dw.routes().for_each_entry_forward_pair(|_, parent| {
      bubbled_seeds.push(parent.clone());
    });
    if !initial_missing {
      let mut removed_targets = Vec::new();
      dw.routes().entry_subscribers().collect_file_subscribers(
        |path| {
          dw.files
            .get(path)
            .is_none_or(|rec| rec.reported != ReportedBaseline::Absent)
        },
        &mut removed_targets,
        direct_logical_deps,
      );
      for target in removed_targets {
        dw.mark_reported_absent(&target);
      }
    }
  }
}

/// Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
/// the first existing ancestor (then switch to pure in-memory worklist propagation).
fn propagate_removed_ancestors(
  manager: &WatcherManager,
  analyzer: &RecommendedAnalyzer,
  target: &EventTarget<'_>,
  now: u64,
  mut bubbled_seeds: Vec<InternedPath>,
  symlink_watch_targets: &mut Vec<SymlinkWatchTarget>,
  acc: &mut RemoveAccumulator,
) {
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if os_dir_path(&ancestor).exists() {
      bubbled_seeds.push(ancestor);
      break;
    }
    analyzer.invalidate_path(&ancestor);
    let mut ancestor_file_deps = Vec::new();
    collect_removed_dir_subscribers(
      manager,
      &ancestor,
      false,
      &mut ancestor_file_deps,
      &mut bubbled_seeds,
    );
    for logical in ancestor_file_deps {
      let logical = logical.into_interned();
      acc.direct_file_deps.insert(logical.clone());
      acc.file_or_missing_deps.insert(logical.clone());
      acc.associated.push(logical.clone(), FsEventKind::Remove);
      acc.raw.push(logical, FsEventKind::Remove);
    }
    symlink_watch_targets.extend(manager.handle_directory_removed(&ancestor));
    manager
      .router()
      .deliver_removed_ancestor(&ancestor, |delivery| {
        let logical = delivery.logical.into_interned();
        if delivery.role == DeliveryRole::Missing {
          acc.file_or_missing_deps.insert(logical.clone());
        }
        acc.associated.push(logical, delivery.kind);
      });
  }

  if !bubbled_seeds.is_empty() {
    manager
      .router()
      .deliver_bubbled_changes(bubbled_seeds, Some(now), |delivery| {
        acc
          .associated
          .push(delivery.logical.into_interned(), delivery.kind);
      });
  }
}
