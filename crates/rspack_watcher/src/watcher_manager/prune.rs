use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{WatcherManager, normalize_dir_path, os_dir_path};
use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  paths::{LogicalPath, TargetPath, TargetRef},
};

pub(crate) struct RemovedSubtreeOutcome {
  pub(crate) retained_dirs: Vec<InternedPath>,
  pub(crate) pruned_dirs: Vec<InternedPath>,
}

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
  fn mutate_and_reset_if_unowned(
    &self,
    norm: &InternedPath,
    mut mutate: impl FnMut(&mut DirectoryWatcher),
  ) -> bool {
    let mut detach_parent = false;
    self.mutate_and_prune(norm, &mut |dw| {
      mutate(dw);
      if let Some(reset) = dw.reset_if_unowned() {
        detach_parent = reset.detach_parent;
        true
      } else {
        false
      }
    });
    detach_parent
  }

  pub(crate) fn remove_file_subscription(
    &self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
  ) {
    if let Some(dir) = DirectoryWatcher::owner(target.as_interned())
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.entry_subscribers_mut()
        .remove(target, kind, logical_path);
    }
  }

  pub(crate) fn prune_file_record(&self, target: &TargetPath, removed_kind: WatcherSubKind) {
    let path = target.as_interned();
    let Some(dir) = DirectoryWatcher::owner(path) else {
      return;
    };
    let below_context = removed_kind.is_file_level()
      && path.ancestors().skip(1).any(|ancestor| {
        self
          .directories
          .get(&normalize_dir_path(&InternedPath::from(ancestor)))
          .is_some_and(|dw| dw.has_explicit_directory_sub())
      });
    let detach_parent = self.mutate_and_reset_if_unowned(&dir, |dw| {
      if removed_kind.is_file_level()
        && !dw.entry_subscribers().has_file(target)
        && dw.entry_subscribers().has_missing(target)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      let _ = self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn remove_directory_subscription(
    &self,
    target_dir: TargetRef<'_>,
    logical_dir: &LogicalPath,
  ) {
    let norm = normalize_dir_path(target_dir.as_interned());
    if let Some(mut dw) = self.directories.get_mut(&norm) {
      dw.dir_subscribers_mut().remove(logical_dir);
    }
  }

  async fn collect_demote_chain(
    &self,
    norm: &InternedPath,
    has_parent_context: bool,
  ) -> Option<Vec<DemoteLink>> {
    let mut chain = Vec::new();
    let mut current = norm.clone();
    loop {
      let parent = DirectoryWatcher::owner(&current)?;
      let parent_active = self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.is_active_directory());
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
    for link in chain.into_iter().rev() {
      self
        .watcher_mut(&link.parent)
        .set_directory(&link.child, link.birthtime, None, true);
      self
        .watcher_mut(&link.child)
        .attach_parent_context(link.parent);
    }
    true
  }

  /// Prune an unwatched explicit directory after additions in the same batch
  /// have registered. When `defer_prune` is true, a zero-owner DW with a
  /// non-zero `last_watch_event` is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning.
  pub(crate) async fn prune_directory(
    &self,
    target_dir: &TargetPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(target_dir.as_interned());
    let (detach_parent, has_parent_context) = {
      let mut dw = self.directories.get_mut(&norm)?;
      if dw.has_explicit_directory_sub() {
        return None;
      }
      self.absent_dws.remove(&norm);
      (dw.clear_symlink_parent_watch(), dw.parent_context.is_some())
    };
    if detach_parent {
      let _ = self.detach_parent_watch(&norm);
    }

    let has_active_ancestor = has_parent_context
      || norm.ancestors().skip(1).any(|ancestor| {
        self
          .get(&InternedPath::from(ancestor))
          .is_some_and(|dw| dw.is_active_directory())
      });
    if has_active_ancestor {
      self
        .prune_directory_under_active_ancestor(norm, has_parent_context)
        .await;
      return None;
    }

    let mut removed_subdirs = Vec::new();
    let mut deferred = None;
    let mut detach_unowned = false;
    self.mutate_and_prune(&norm, &mut |dw| {
      if dw.is_active_directory() {
        return false;
      }
      dw.disable_nested_watching();
      dw.scan_mut().cancel();
      removed_subdirs = dw.nested_child_dirs();
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && dw.has_observed_activity() {
        deferred = Some(norm.clone());
        return false;
      }
      if let Some(reset) = dw.reset_if_unowned() {
        detach_unowned = reset.detach_parent;
        true
      } else {
        false
      }
    });
    if detach_unowned {
      let _ = self.detach_parent_watch(&norm);
    }
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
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
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |dw| {
        dw.remove_subdir(&norm);
      });
    }
    self.unsubscribe_parents(vec![norm]);
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) -> Vec<InternedPath> {
    let mut pruned = Vec::new();
    for norm in candidates {
      let mut removed = false;
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        if let Some(reset) = dw.reset_if_unowned() {
          removed = true;
          detach_parent = reset.detach_parent;
          true
        } else {
          false
        }
      });
      if removed {
        pruned.push(norm.clone());
      }
      if detach_parent {
        pruned.extend(self.detach_parent_watch(&norm));
      }
    }
    pruned
  }

  /// Removes `child` from its parent DW's `parent_watch_targets` and cascades
  /// upward while parents lose their last owner. Returns every ancestor DW
  /// pruned so callers can release their OS watches immediately.
  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) -> Vec<InternedPath> {
    let mut pruned = Vec::new();
    let mut owned_current: Option<InternedPath> = None;
    loop {
      let current = owned_current.as_ref().unwrap_or(child);
      let Some(parent) = DirectoryWatcher::owner(current) else {
        break;
      };
      let mut parent_removed = false;
      let mut parent_detach = false;
      self.mutate_and_prune(&parent, &mut |dw| {
        dw.detach_parent_watch_target(current);
        if let Some(reset) = dw.reset_if_unowned() {
          parent_removed = true;
          parent_detach = reset.detach_parent;
          true
        } else {
          false
        }
      });
      if parent_removed {
        pruned.push(parent.clone());
      }
      if !parent_detach {
        break;
      }
      owned_current = Some(parent);
    }
    pruned
  }

  pub(crate) fn unsubscribe_parents(&self, initial_dirs: Vec<InternedPath>) {
    let mut stack = initial_dirs;
    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.clear_parent_context();
        if !dw.has_explicit_directory_sub() {
          dw.disable_nested_watching();
          dw.scan_mut().cancel();
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          if let Some(reset) = dw.reset_if_unowned() {
            detach_parent = reset.detach_parent;
            true
          } else {
            false
          }
        } else {
          false
        }
      });
      if detach_parent {
        let _ = self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) -> RemovedSubtreeOutcome {
    self.clear_directory_tree(root, true)
  }

  pub(crate) fn handle_directory_not_dir(&self, root: &InternedPath) {
    let _ = self.clear_directory_tree(root, false);
  }

  pub(crate) fn clear_removed_subdirs(&self, subdirs: Vec<InternedPath>) {
    let _ = self.clear_directory_subtree_stack(subdirs);
  }

  fn clear_directory_tree(
    &self,
    root: &InternedPath,
    clear_parent_file: bool,
  ) -> RemovedSubtreeOutcome {
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = DirectoryWatcher::owner(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if clear_parent_file {
          dw.set_missing(&root_norm, true);
        } else {
          dw.remove_subdir(&root_norm);
        }
      });
    }

    self.clear_directory_subtree_stack(vec![root_norm])
  }

  fn clear_directory_subtree_stack(&self, mut stack: Vec<InternedPath>) -> RemovedSubtreeOutcome {
    let mut retained_dirs = Vec::new();
    let mut pruned_dirs = Vec::new();
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      let mut retained = false;
      let mut pruned = false;
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        dw.clear_parent_context();
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          retained = true;
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          if !dw.has_any_owner() {
            detach_parent = dw.take_parent_watch().is_active();
            pruned = true;
            true
          } else {
            if dw.clear_symlink_parent_watch() {
              detach_parent = true;
            }
            retained = true;
            false
          }
        }
      });
      if pruned {
        pruned_dirs.push(dir.clone());
      }
      if detach_parent {
        pruned_dirs.extend(self.detach_parent_watch(&dir));
      }
      if retained {
        retained_dirs.push(dir);
      }
    }
    RemovedSubtreeOutcome {
      retained_dirs,
      pruned_dirs,
    }
  }
}
