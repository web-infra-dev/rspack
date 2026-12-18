use std::sync::Arc;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{
  EventTarget,
  associations::{UniqueEvents, record_ancestor_change, record_ancestor_removal},
};
use crate::{
  FsEvent, FsEventKind, ResolvedEvents,
  analyzer::Analyzer,
  graph::DirGraph,
  paths::{LogicalPath, normalize_dir_path, os_dir_path},
  time::ReportedBaseline,
  watcher_manager::WatcherManager,
};

#[derive(Clone, Copy)]
pub(super) struct RemoveOptions {
  pub(super) initial_missing: bool,
  pub(super) is_scan: bool,
  pub(super) is_disk: bool,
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
    graph: &DirGraph,
    target: &EventTarget<'_>,
    direct_logical_deps: Vec<LogicalPath>,
    initial_missing: bool,
  ) -> Self {
    let mut acc = Self::default();
    let parent_missing_logicals = if initial_missing {
      graph.parent_missing_logical_paths(&target.norm)
    } else {
      InternedPathSet::default()
    };

    if let Some(dw) = graph.get_dir(&target.norm)
      && dw.has_explicit_directory_sub(&graph.subs)
    {
      for logical in dw.logical_directories(&graph.subs) {
        if initial_missing && parent_missing_logicals.contains(&logical.normalized_dir()) {
          continue;
        }
        let logical = logical.into_interned();
        acc.explicit_dir_deps.insert(logical.clone());
        let event = FsEvent::new(logical, FsEventKind::Remove);
        acc.associated.push(event.clone());
        acc.raw.push(event);
      }
    }

    acc.record_removed_files(direct_logical_deps);
    acc
  }

  fn record_removed_files(&mut self, logicals: Vec<LogicalPath>) {
    for logical in logicals {
      let logical = logical.into_interned();
      self.direct_file_deps.insert(logical.clone());
      self.file_or_missing_deps.insert(logical.clone());
      let event = FsEvent::new(logical, FsEventKind::Remove);
      self.associated.push(event.clone());
      self.raw.push(event);
    }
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
  analyzer: &impl Analyzer,
  target: &EventTarget<'_>,
  retargeted_links: &[LogicalPath],
  options: RemoveOptions,
) -> Option<ResolvedEvents> {
  let mut acc = {
    let mut graph = manager.lock_graph();
    let mut direct_logical_deps = clear_removed_target(&mut graph, target, options);
    // A retargeted link already reported a change. Its absent target should
    // only notify ancestors if another subscription needs the initial removal.
    if !retargeted_links.is_empty() {
      direct_logical_deps.retain(|dep| !retargeted_links.contains(dep));
    }
    let mut acc = RemoveAccumulator::collect_direct(
      &graph,
      target,
      direct_logical_deps,
      options.initial_missing,
    );
    if retargeted_links.is_empty() || !acc.associated.is_empty() {
      propagate_removed_ancestors(&mut graph, analyzer, target, options.now, &mut acc);
    }
    acc
  };

  if options.is_scan {
    analyzer.invalidate_path(target.path);
    for dep in acc.associated.iter() {
      analyzer.invalidate_path(&dep.path);
    }
  }

  let _ = &mut acc;
  acc.into_resolved(target, options.initial_missing)
}

pub(super) fn remove_ignored_file_parent(
  manager: &WatcherManager,
  target: &EventTarget<'_>,
) -> Option<ResolvedEvents> {
  let mut files = Vec::new();
  {
    let mut graph = manager.lock_graph();
    collect_removed_dir_file_subs(&mut graph, &target.norm, &mut files);
    graph.clear_directory_tree(&target.norm, true);
  }
  let mut acc = RemoveAccumulator::default();
  acc.record_removed_files(files);
  acc.into_resolved(target, false)
}

fn collect_removed_dir_file_subs(
  graph: &mut DirGraph,
  dir: &InternedPath,
  out: &mut Vec<LogicalPath>,
) {
  let Some(dir_id) = graph.get_dir_id(dir) else {
    return;
  };
  let DirGraph { dirs, subs, .. } = graph;
  let dw = &mut dirs[dir_id];
  let file_subs = dw.collect_file_subscribers(subs);
  for (file_path, logicals) in file_subs {
    let was_present = dw
      .files
      .get(&file_path)
      .is_some_and(|rec| rec.time.is_some() && rec.reported != ReportedBaseline::Absent);
    if was_present {
      dw.mark_reported_absent(&file_path);
      out.extend(logicals);
    }
  }
}

fn collect_removed_subtree_file_subs(
  graph: &mut DirGraph,
  root: &InternedPath,
  include_root: bool,
  descendants: &[InternedPath],
  out: &mut Vec<LogicalPath>,
) {
  if include_root {
    collect_removed_dir_file_subs(graph, root, out);
  }
  for dw_key in descendants {
    collect_removed_dir_file_subs(graph, dw_key, out);
  }
}

fn clear_removed_target(
  graph: &mut DirGraph,
  target: &EventTarget<'_>,
  options: RemoveOptions,
) -> Vec<LogicalPath> {
  let mut was_file = false;
  let mut was_dir = false;
  let mut direct_logical_deps = Vec::new();

  if let Some(owner_dir) = target.owner.as_ref()
    && let Some(owner_id) = graph.get_dir_id(owner_dir)
  {
    let mut closed = Vec::new();
    {
      let DirGraph { dirs, subs, .. } = graph;
      let dw = &mut dirs[owner_id];
      was_dir = dw.directories.contains_key(&target.norm);
      was_file = dw.context_files.contains(target.path)
        || dw
          .files
          .get(target.path)
          .is_some_and(|rec| rec.time.is_some());
      let already_reported_absent = options.is_disk
        && !was_dir
        && dw
          .files
          .get(target.path)
          .is_some_and(|rec| rec.time.is_none() && rec.reported == ReportedBaseline::Absent);
      let is_file_or_missing = dw.has_entry_sub(subs, target.path);
      direct_logical_deps = if options.initial_missing {
        dw.initial_missing_logical_paths(subs, target.path)
      } else if already_reported_absent {
        Vec::new()
      } else {
        dw.file_or_missing_logical_paths(subs, target.path, true, true)
      };
      dw.set_missing(target.path, options.initial_missing, &mut closed);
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
    }
    graph.close_subs(closed);
    graph.teardown_if_unreferenced(owner_id);
  }

  let target_is_dir = was_dir || graph.contains_dir(&target.norm);
  let sweep_target = (target_is_dir || (!was_file && graph.has_descendant_dir(&target.norm)))
    && !graph.is_subtree_swept(&target.norm);
  if sweep_target {
    graph.mark_subtree_swept(&target.norm);
    let affected_dws = if !was_file {
      graph.collect_descendant_dirs(&target.norm)
    } else {
      Vec::new()
    };

    collect_removed_subtree_file_subs(
      graph,
      &target.norm,
      target_is_dir,
      &affected_dws,
      &mut direct_logical_deps,
    );

    if target_is_dir {
      graph.clear_directory_tree(&target.norm, true);
    }

    for dw_key in affected_dws {
      graph.clear_directory_tree(&dw_key, true);
    }
  }

  direct_logical_deps
}

/// Because `lstat(path)` failed, check ancestors on disk ONLY until we reach
/// the first existing ancestor (then switch to pure in-memory propagation).
fn propagate_removed_ancestors(
  graph: &mut DirGraph,
  analyzer: &impl Analyzer,
  target: &EventTarget<'_>,
  now: u64,
  acc: &mut RemoveAccumulator,
) {
  let mut checking_disk = true;
  for ancestor_path in target.path.ancestors().skip(1) {
    let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
    if checking_disk {
      if os_dir_path(&ancestor).exists() {
        checking_disk = false;
      } else {
        analyzer.invalidate_path(&ancestor);
        if !graph.is_subtree_swept(&ancestor) {
          graph.mark_subtree_swept(&ancestor);
          let descendants = graph.collect_descendant_dirs(&ancestor);
          let mut removed_files = Vec::new();
          collect_removed_subtree_file_subs(
            graph,
            &ancestor,
            true,
            &descendants,
            &mut removed_files,
          );
          acc.record_removed_files(removed_files);
          graph.clear_directory_tree(&ancestor, true);
          for dw_key in descendants {
            graph.clear_directory_tree(&dw_key, true);
          }
        }
        record_ancestor_removal(
          graph,
          &ancestor,
          &mut acc.associated,
          &mut acc.file_or_missing_deps,
        );
        continue;
      }
    }

    record_ancestor_change(graph, &ancestor, Some(now), &mut acc.associated);
  }
}
