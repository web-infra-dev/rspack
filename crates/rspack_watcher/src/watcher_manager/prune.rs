use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::WatcherManager;
use crate::{
  graph::{DirGraph, ExternalEntryKind, SubId},
  paths::{TargetPath, normalize_dir_path, os_dir_path, owner_path},
};

struct DemoteLink {
  parent: InternedPath,
  child: InternedPath,
  birthtime: SystemTime,
}

fn probe_demotable_dir(path: &InternedPath, follow_symlinks: bool) -> Option<SystemTime> {
  let os_path = os_dir_path(path);
  let meta = std::fs::symlink_metadata(&*os_path).ok()?;
  let is_dir = if meta.file_type().is_symlink() {
    follow_symlinks && os_path.is_dir()
  } else {
    meta.is_dir()
  };
  if !is_dir {
    return None;
  }
  Some(
    meta
      .created()
      .ok()
      .or_else(|| meta.modified().ok())
      .unwrap_or(SystemTime::UNIX_EPOCH),
  )
}

impl WatcherManager {
  pub(crate) fn detach_sub_deferred(&self, sub_id: SubId) {
    self.lock_graph().detach_sub_deferred(sub_id);
  }

  pub(crate) fn prune_file_record(&self, target: &TargetPath, removed_kind: ExternalEntryKind) {
    let path = target.as_interned();
    let Some(dir) = owner_path(path) else {
      return;
    };
    let mut graph = self.lock_graph();
    let Some(dir_id) = graph.get_dir_id(&dir) else {
      return;
    };
    let below_context = removed_kind.is_file_level()
      && path.ancestors().skip(1).any(|ancestor| {
        let anc = normalize_dir_path(&InternedPath::from(ancestor));
        graph
          .get_dir(&anc)
          .is_some_and(|dw| dw.has_explicit_directory_sub(&graph.subs))
      });
    {
      let DirGraph { dirs, subs, .. } = &mut *graph;
      let dw = &mut dirs[dir_id];
      if removed_kind.is_file_level()
        && !dw.has_file(subs, path)
        && dw.has_missing(subs, path)
        && !below_context
        && !dw.is_active_directory(subs)
      {
        dw.clear_file(path, |record| record.time = None);
      }
    }
    let mut closed = Vec::new();
    graph.maybe_release_parent_guard(dir_id, &mut closed);
    graph.close_subs(closed);
    graph.teardown_if_unreferenced(dir_id);
  }

  pub(crate) fn prune_missing_dir(&self, target: &TargetPath) {
    let mut graph = self.lock_graph();
    let Some(dir_id) = graph.get_dir_id(target.as_interned()) else {
      return;
    };
    let mut closed = Vec::new();
    graph.maybe_release_parent_guard(dir_id, &mut closed);
    graph.close_subs(closed);
    graph.teardown_if_unreferenced(dir_id);
  }

  async fn collect_demote_chain(
    &self,
    norm: &InternedPath,
    has_parent_context: bool,
  ) -> Option<Vec<DemoteLink>> {
    let mut chain = Vec::new();
    let mut current = norm.clone();
    loop {
      let parent = owner_path(&current)?;
      let parent_active = {
        let graph = self.lock_graph();
        graph
          .get_dir(&parent)
          .is_some_and(|dw| dw.is_active_directory(&graph.subs))
      };
      let skip_ignore_check = has_parent_context && parent_active && current == *norm;
      if !skip_ignore_check && self.is_ignored_path(current.as_ref()).await {
        return None;
      }
      let birthtime = probe_demotable_dir(&current, self.follow_symlinks)?;
      chain.push(DemoteLink {
        parent: parent.clone(),
        child: current,
        birthtime,
      });
      if parent_active {
        return Some(chain);
      }
      current = parent;
    }
  }

  async fn demote_to_ancestor(&self, norm: &InternedPath, has_parent_context: bool) -> bool {
    let Some(chain) = self.collect_demote_chain(norm, has_parent_context).await else {
      return false;
    };
    let mut graph = self.lock_graph();
    for link in chain.into_iter().rev() {
      let (parent_id, _) = graph.get_or_create_dir(&link.parent, None);
      let has_entry_sub = {
        let DirGraph { dirs, subs, .. } = &mut *graph;
        dirs[parent_id].has_entry_sub(subs, &link.child)
      };
      graph.dirs[parent_id].set_directory(&link.child, link.birthtime, None, true, has_entry_sub);
      graph.attach_nested_child(parent_id, &link.child, 0);
    }
    true
  }

  /// Prune an unwatched explicit directory after additions in the same batch
  /// have registered. When `defer_prune` is true, a zero-ref `DirNode` with a
  /// non-zero observed activity is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning.
  pub(crate) async fn prune_directory(
    &self,
    target_dir: &TargetPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(target_dir.as_interned());
    let has_parent_context = {
      let mut graph = self.lock_graph();
      let dir_id = graph.get_dir_id(&norm)?;
      if graph.dirs[dir_id].has_explicit_directory_sub(&graph.subs) {
        return None;
      }
      graph.absent_dirs.remove(&dir_id);
      graph.release_parent_guard_now(dir_id);
      graph
        .dirs
        .get(dir_id)
        .is_some_and(|dw| dw.has_nested_parent(&graph.subs))
    };

    let has_active_ancestor = has_parent_context || {
      let graph = self.lock_graph();
      norm.ancestors().skip(1).any(|ancestor| {
        let anc = InternedPath::from(ancestor);
        graph
          .get_dir(&anc)
          .is_some_and(|dw| dw.is_active_directory(&graph.subs))
      })
    };
    if has_active_ancestor {
      self
        .prune_directory_under_active_ancestor(norm, has_parent_context)
        .await;
      return None;
    }

    let mut graph = self.lock_graph();
    let dir_id = graph.get_dir_id(&norm)?;
    if graph.dirs[dir_id].is_active_directory(&graph.subs) {
      return None;
    }
    let mut closed = Vec::new();
    {
      let DirGraph { dirs, subs, .. } = &mut *graph;
      let dw = &mut dirs[dir_id];
      dw.recompute_nesting(subs, &mut closed);
      dw.scan_mut().cancel();
    }
    graph.close_subs(closed);

    let dw = graph.dirs.get(dir_id)?;
    if dw.refs > 0 {
      return None;
    }
    if defer_prune && dw.has_observed_activity() {
      return Some(norm);
    }
    graph.teardown_if_unreferenced(dir_id);
    None
  }

  async fn prune_directory_under_active_ancestor(
    &self,
    norm: InternedPath,
    has_parent_context: bool,
  ) {
    if self.demote_to_ancestor(&norm, has_parent_context).await {
      return;
    }
    if std::fs::symlink_metadata(os_dir_path(&norm).as_ref()).is_err() {
      self.handle_directory_removed(&norm);
      return;
    }
    let mut graph = self.lock_graph();
    if let Some(parent) = owner_path(&norm)
      && let Some(parent_id) = graph.get_dir_id(&parent)
    {
      let mut closed = Vec::new();
      graph.dirs[parent_id].remove_subdir(&norm, &mut closed);
      graph.close_subs(closed);
      graph.teardown_if_unreferenced(parent_id);
    }
    if let Some(dir_id) = graph.get_dir_id(&norm) {
      let mut closed = Vec::new();
      let nested_subs: Vec<SubId> = graph.dirs[dir_id]
        .self_subs
        .iter()
        .copied()
        .filter(|&id| {
          graph.subs.get(id).is_some_and(|s| {
            !s.closed && matches!(s.consumer, crate::graph::SubConsumer::NestedChild { .. })
          })
        })
        .collect();
      closed.extend(nested_subs);
      graph.close_subs(closed);
      graph.teardown_if_unreferenced(dir_id);
    }
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    let mut graph = self.lock_graph();
    for norm in candidates {
      if let Some(dir_id) = graph.get_dir_id(&norm) {
        let mut closed = Vec::new();
        graph.maybe_release_parent_guard(dir_id, &mut closed);
        graph.close_subs(closed);
        graph.teardown_if_unreferenced(dir_id);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) {
    self.lock_graph().clear_directory_tree(root, true);
  }
}
