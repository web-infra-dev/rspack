use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{EventTarget, associations::UniqueEvents};
use crate::{
  FsEventKind, ResolvedEvents,
  analyzer::{Analyzer, RecommendedAnalyzer},
  directory_watcher::DirectoryWatcher,
  paths::LogicalPath,
  router::DeliveryRole,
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

pub(super) fn handle_remove_event(
  manager: &Arc<WatcherManager>,
  analyzer: &Arc<RecommendedAnalyzer>,
  target: &EventTarget<'_>,
  options: RemoveOptions,
) -> Option<ResolvedEvents> {
  let (direct_logical_deps, removed_forward_parents) =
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
    &mut acc,
  );

  if options.is_scan {
    analyzer.invalidate_path(target.path);
    for dep in acc.associated.iter() {
      analyzer.invalidate_path(&dep.path);
    }
  }

  acc.into_resolved(target, options.initial_missing)
}

fn clear_removed_target(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
  options: RemoveOptions,
) -> (Vec<LogicalPath>, Vec<InternedPath>) {
  let mut was_file = false;
  let mut was_dir = false;
  let mut direct_logical_deps = Vec::new();
  let mut removed_forward_parents = Vec::new();

  let mut removed_file_forward_target = None;
  if let Some(owner_dir) = target.owner.as_ref() {
    manager.update_watcher(owner_dir, |dw| {
      was_dir = dw.directories.contains(&target.norm);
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
      removed_file_forward_target = dw.routes_mut().remove_outgoing_file_forward(target.path);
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
    if let Some(old_target) = removed_file_forward_target {
      manager.detach_file_symlink_forwards_batch(vec![(owner_dir.clone(), old_target)]);
    }
  }

  if was_dir || manager.directories.contains_key(&target.norm) {
    let mut dir_forward_parents = Vec::new();
    if let Some(dw) = manager.directories.get(&target.norm) {
      let lexical_owner = DirectoryWatcher::owner(&target.norm);
      dw.routes().for_each_forward_parent(|parent| {
        if lexical_owner.as_ref() != Some(parent) {
          dir_forward_parents.push(parent.clone());
        }
      });
      dw.routes().for_each_entry_forward_pair(|_, parent| {
        removed_forward_parents.push(parent.clone());
      });
    }
    if manager.follow_symlinks && !dir_forward_parents.is_empty() {
      let surviving = super::symlink_sync::demote_dangling_symlink_aliases(
        manager,
        &target.norm,
        &dir_forward_parents,
      );
      removed_forward_parents.extend(surviving);
    }
    removed_forward_parents.extend(dir_forward_parents);
    manager.handle_directory_removed(&target.norm);
  }

  if !options.is_scan && manager.follow_symlinks {
    super::symlink_sync::mirror_remove_to_symlink_aliases(manager, target.path);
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
      manager.handle_directory_removed(&dw_key);
    }
  }

  (direct_logical_deps, removed_forward_parents)
}

/// Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
/// the first existing ancestor (then switch to pure in-memory worklist propagation).
fn propagate_removed_ancestors(
  manager: &WatcherManager,
  analyzer: &RecommendedAnalyzer,
  target: &EventTarget<'_>,
  now: u64,
  mut bubbled_seeds: Vec<InternedPath>,
  acc: &mut RemoveAccumulator,
) {
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if os_dir_path(&ancestor).exists() {
      bubbled_seeds.push(ancestor);
      break;
    }
    analyzer.invalidate_path(&ancestor);
    let mut ancestor_forward_parents = Vec::new();
    if let Some(dw) = manager.directories.get(&ancestor) {
      let lexical_owner = DirectoryWatcher::owner(&ancestor);
      dw.routes().for_each_forward_parent(|parent| {
        if lexical_owner.as_ref() != Some(parent) {
          ancestor_forward_parents.push(parent.clone());
        }
      });
      dw.routes().for_each_entry_forward_pair(|_, parent| {
        bubbled_seeds.push(parent.clone());
      });
    }
    if manager.follow_symlinks && !ancestor_forward_parents.is_empty() {
      let surviving = super::symlink_sync::demote_dangling_symlink_aliases(
        manager,
        &ancestor,
        &ancestor_forward_parents,
      );
      bubbled_seeds.extend(surviving);
    }
    bubbled_seeds.extend(ancestor_forward_parents);
    manager.handle_directory_removed(&ancestor);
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
