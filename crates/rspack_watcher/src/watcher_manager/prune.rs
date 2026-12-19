use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathSet};

use super::{WatcherManager, attach::FollowedSymlinkAttach};
use crate::{
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  paths::{LogicalPath, TargetPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
  symlink_scope::ScopeId,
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
    if let Some(dir) = owner_path(target.as_interned())
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.entry_subscribers_mut()
        .remove(target, kind, logical_path);
    }
  }

  pub(crate) fn prune_file_record(&self, target: &TargetPath, removed_kind: WatcherSubKind) {
    let path = target.as_interned();
    let Some(dir) = owner_path(path) else {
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
      self.unreadable_dws.remove(&dir);
      self.detach_parent_watch(&dir);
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
      let parent = owner_path(&current)?;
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

  pub(crate) fn forget_waiting_entry(
    &self,
    scope: Option<ScopeId>,
    dir: &InternedPath,
    entry: &InternedPath,
  ) {
    if let Some(sid) = scope {
      self.symlink_scopes.forget_waiting_entry(sid, dir, entry);
    }
  }

  pub(crate) fn forget_waiting_for_dir(&self, scope: Option<ScopeId>, dir: &InternedPath) {
    if let Some(sid) = scope {
      self.symlink_scopes.forget_waiting_for_dir(sid, dir);
    }
  }

  pub(crate) fn release_followed_dir_symlink(
    &self,
    scope: Option<ScopeId>,
    owner_dir: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
  ) -> Option<FollowedSymlinkAttach> {
    self.dec_dir_symlink_edges(1);
    let mut handover = None;
    if let Some(sid) = scope {
      let mut candidate = self
        .symlink_scopes
        .release_target(sid, real_path, owner_dir, entry_path);
      while let Some((next_parent, next_entry)) = candidate {
        let eligible = self
          .directories
          .get(&next_parent)
          .is_some_and(|dw| dw.nested_watching && dw.directories.contains(&next_entry));
        if eligible
          && let Some(attach) =
            self.attach_followed_dir_symlink(&next_parent, &next_entry, real_path, None, None, None)
        {
          handover = Some(attach);
          break;
        }
        candidate = self.symlink_scopes.pop_waiting(sid, real_path);
      }
    }

    let owner_still_follows = self.directories.get(owner_dir).is_some_and(|dw| {
      dw.followed_dir_symlinks
        .values()
        .any(|target| target == real_path)
    });
    if !owner_still_follows {
      self.unsubscribe_symlink_parent(owner_dir, real_path);
    }
    handover
  }

  fn unsubscribe_symlink_parent(&self, parent: &InternedPath, target: &InternedPath) {
    let mut detach_parent = false;
    let mut removed_subdirs = Vec::new();
    let mut released_followed = Vec::new();
    let mut scope = None;

    self.mutate_and_prune(target, &mut |dw| {
      dw.remove_symlink_parent(parent);
      if dw.is_active_directory() {
        return false;
      }
      dw.disable_nested_watching();
      dw.scan_mut().cancel();
      detach_parent = dw.take_watching_parent();
      removed_subdirs = dw.nested_child_dirs();
      released_followed = dw.take_followed_dir_symlinks();
      scope = dw.scope;
      dw.reset_if_unowned().is_some()
    });

    if detach_parent {
      self.detach_parent_watch(target);
    }
    self.forget_waiting_for_dir(scope, target);
    for (entry, real) in released_followed {
      self.release_followed_dir_symlink(scope, target, &entry, &real);
    }
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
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
      self.unreadable_dws.remove(&norm);
      (dw.take_watching_parent(), dw.parent_context.is_some())
    };
    if detach_parent {
      self.detach_parent_watch(&norm);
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
    let mut released_followed = Vec::new();
    let mut scope = None;
    let mut deferred = None;
    self.mutate_and_prune(&norm, &mut |dw| {
      if dw.is_active_directory() {
        return false;
      }
      dw.disable_nested_watching();
      dw.scan_mut().cancel();
      removed_subdirs = dw.nested_child_dirs();
      released_followed = dw.take_followed_dir_symlinks();
      scope = dw.scope;
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && dw.has_observed_activity() {
        deferred = Some(norm.clone());
        return false;
      }
      dw.reset_if_unowned().is_some()
    });
    self.forget_waiting_for_dir(scope, &norm);
    for (entry, real) in released_followed {
      self.release_followed_dir_symlink(scope, &norm, &entry, &real);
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
    if let Some(parent) = owner_path(&norm) {
      self.update_watcher(&parent, |dw| {
        dw.remove_subdir(&norm);
      });
    }
    self.unsubscribe_parents(vec![norm]);
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let detach_parent = self.mutate_and_reset_if_unowned(&norm, |_| {});
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
    self.run_cycle_gc_if_needed();
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let mut owned_current: Option<InternedPath> = None;
    loop {
      let current = owned_current.as_ref().unwrap_or(child);
      let Some(parent) = owner_path(current) else {
        break;
      };
      let parent_detach = self.mutate_and_reset_if_unowned(&parent, |dw| {
        dw.detach_parent_watch_target(current);
      });
      if !parent_detach {
        break;
      }
      owned_current = Some(parent);
    }
  }

  pub(crate) fn unsubscribe_parents(&self, initial_dirs: Vec<InternedPath>) {
    let mut stack = initial_dirs;
    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      let mut released_followed = Vec::new();
      let mut scope = None;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.clear_parent_context();
        if !dw.is_active_directory() {
          dw.disable_nested_watching();
          dw.scan_mut().cancel();
          detach_parent = dw.take_watching_parent();
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          released_followed = dw.take_followed_dir_symlinks();
          scope = dw.scope;
          dw.reset_if_unowned().is_some()
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
      self.forget_waiting_for_dir(scope, &norm);
      for (entry, real) in released_followed {
        self.release_followed_dir_symlink(scope, &norm, &entry, &real);
      }
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) {
    self.clear_directory_tree(root, true);
  }

  pub(crate) fn handle_directory_not_dir(&self, root: &InternedPath) {
    self.clear_directory_tree(root, false);
  }

  pub(crate) fn clear_removed_subdirs(&self, subdirs: Vec<InternedPath>) {
    self.clear_directory_subtree_stack(subdirs);
  }

  fn clear_directory_tree(&self, root: &InternedPath, clear_parent_file: bool) {
    let root_norm = normalize_dir_path(root);
    if let Some(parent) = owner_path(&root_norm) {
      self.update_watcher(&parent, |dw| {
        if clear_parent_file {
          dw.set_missing(&root_norm, true);
        } else {
          dw.remove_subdir(&root_norm);
        }
      });
    }

    self.clear_directory_subtree_stack(vec![root_norm]);
  }

  fn clear_directory_subtree_stack(&self, mut stack: Vec<InternedPath>) {
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      let mut released_followed = Vec::new();
      let mut scope = None;
      self.mutate_and_prune(&dir, &mut |dw| {
        let removed = dw.on_directory_removed_classified();
        stack.extend(removed.real_subdirs);
        released_followed = removed.followed_symlinks;
        scope = removed.scope;
        dw.clear_parent_context();
        self.unreadable_dws.remove(&dir);
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          detach_parent = dw.take_watching_parent();
          !dw.has_any_owner()
        }
      });
      if detach_parent {
        self.detach_parent_watch(&dir);
      }
      self.forget_waiting_for_dir(scope, &dir);
      for (entry, real) in released_followed {
        self.release_followed_dir_symlink(scope, &dir, &entry, &real);
      }
    }
    self.run_cycle_gc_if_needed();
  }

  pub(crate) fn run_cycle_gc_if_needed(&self) {
    if !self.has_dir_symlinks() {
      return;
    }
    let unreachable = crate::symlink_scope::collect_unreachable_dirs(self);
    if unreachable.is_empty() {
      return;
    }
    let unreachable_set: InternedPathSet = unreachable.iter().cloned().collect();
    for dir in &unreachable {
      let scope = self.directories.get(dir).and_then(|dw| dw.scope);
      self.forget_waiting_for_dir(scope, dir);
    }
    for dir in unreachable {
      let Some((_, mut dw)) = self.directories.remove(&dir) else {
        continue;
      };
      self.record_ancestor_dw_remove(&dir);
      self.absent_dws.remove(&dir);
      self.unreadable_dws.remove(&dir);
      if !self.has_descendant_dw(&dir) {
        self.swept_absent_subtrees.remove(&dir);
      }
      dw.scan_mut().cancel();
      let detach_parent = dw.take_watching_parent();
      let followed = dw.take_followed_dir_symlinks();
      let scope = dw.scope;
      drop(dw);

      if detach_parent {
        self.detach_parent_watch(&dir);
      }
      if !followed.is_empty() {
        self.dec_dir_symlink_edges(followed.len());
      }
      for (entry, real) in followed {
        if let Some(sid) = scope {
          let mut candidate = self.symlink_scopes.release_target(sid, &real, &dir, &entry);
          while let Some((next_parent, next_entry)) = candidate {
            if !unreachable_set.contains(&next_parent)
              && !unreachable_set.contains(&real)
              && self
                .directories
                .get(&next_parent)
                .is_some_and(|pdw| pdw.nested_watching && pdw.directories.contains(&next_entry))
              && self
                .attach_followed_dir_symlink(&next_parent, &next_entry, &real, None, None, None)
                .is_some()
            {
              break;
            }
            candidate = self.symlink_scopes.pop_waiting(sid, &real);
          }
        }
        if !unreachable_set.contains(&real) {
          self.unsubscribe_symlink_parent(&dir, &real);
        }
      }
    }
  }
}
