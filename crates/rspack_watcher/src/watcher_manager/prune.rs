use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{WatcherManager, nearest_existing_dir, normalize_dir_path, os_dir_path};
use crate::{
  SymlinkWatchTarget,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  paths::{LogicalPath, TargetPath, TargetRef},
  router::{DetachedSymlinks, OutgoingSymlinkTarget},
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
    if let Some(dir) = DirectoryWatcher::owner(target.as_interned())
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.routes_mut()
        .entry_subscribers_mut()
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
        && !dw.routes().entry_subscribers().has_file(target)
        && dw.routes().entry_subscribers().has_missing(target)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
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
      dw.routes_mut().dir_subscribers_mut().remove(logical_dir);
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
    let (detach_parent, has_lexical_forward_parent) = {
      let mut dw = self.directories.get_mut(&norm)?;
      if dw.has_explicit_directory_sub() {
        return None;
      }
      self.absent_dws.remove(&norm);
      let lexical_parent = DirectoryWatcher::owner(&norm);
      let has_lexical = lexical_parent
        .as_ref()
        .is_some_and(|p| dw.routes().has_forward_parent(p));
      (dw.take_watching_parent(), has_lexical)
    };
    if detach_parent {
      self.detach_parent_watch(&norm);
    }

    let has_active_lexical_ancestor = has_lexical_forward_parent
      || norm.ancestors().skip(1).any(|ancestor| {
        self
          .get(&InternedPath::from(ancestor))
          .is_some_and(|dw| dw.is_active_directory())
      });
    if has_active_lexical_ancestor {
      self
        .prune_directory_under_active_ancestor(norm, has_lexical_forward_parent)
        .await;
      return None;
    }

    let mut detached = DetachedSymlinks::default();
    let mut deferred = None;
    self.mutate_and_prune(&norm, &mut |dw| {
      if dw.is_active_directory() {
        return false;
      }
      detached = dw.deactivate_nested();
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && dw.has_observed_activity() {
        deferred = Some(norm.clone());
        return false;
      }
      dw.reset_if_unowned().is_some()
    });
    if !detached.dirs.is_empty() {
      self.cascade_detach_dir_forwards(
        detached
          .dirs
          .into_iter()
          .map(|sub| (norm.clone(), sub))
          .collect(),
      );
    }
    if !detached.files.is_empty() {
      self.detach_file_symlink_forwards_batch(
        detached
          .files
          .into_iter()
          .map(|target| (norm.clone(), target))
          .collect(),
      );
    }
    if !detached.dangling.is_empty() {
      self.detach_dangling_symlink_forwards_batch(
        detached
          .dangling
          .into_iter()
          .map(|target| (norm.clone(), target))
          .collect(),
      );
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
      let _ = self.handle_directory_removed(&norm);
      return;
    }
    if let Some(parent) = DirectoryWatcher::owner(&norm) {
      self.update_watcher(&parent, |dw| {
        dw.remove_subdir(&norm);
      });
      self.cascade_detach_dir_forwards(vec![(parent, norm)]);
    }
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let detach_parent = self.mutate_and_reset_if_unowned(&norm, |_| {});
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let mut owned_current: Option<InternedPath> = None;
    loop {
      let current = owned_current.as_ref().unwrap_or(child);
      let Some(parent) = DirectoryWatcher::owner(current) else {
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

  #[cfg(feature = "testing")]
  pub(crate) fn detach_forward_directory(&self, parent: &InternedPath, target: &InternedPath) {
    let parent_norm = normalize_dir_path(parent);
    let target_norm = normalize_dir_path(target);
    if let Some(mut parent_dw) = self.directories.get_mut(&parent_norm) {
      let _ = parent_dw.routes_mut().remove_outgoing_symlink(&target_norm);
    }
    self.cascade_detach_dir_forwards(vec![(parent_norm, target_norm)]);
  }

  pub(crate) fn detach_outgoing_symlink_target(
    &self,
    parent_norm: InternedPath,
    target: OutgoingSymlinkTarget,
  ) {
    match target {
      OutgoingSymlinkTarget::File(target_file) => {
        self.detach_file_symlink_forwards_batch(vec![(parent_norm, target_file)]);
      }
      OutgoingSymlinkTarget::Dir(target_dir) => {
        self.cascade_detach_dir_forwards(vec![(parent_norm, target_dir)]);
      }
      OutgoingSymlinkTarget::Dangling(target_path) => {
        self.detach_dangling_symlink_forwards_batch(vec![(parent_norm, target_path)]);
      }
    }
  }

  #[inline(never)]
  pub(crate) fn detach_symlink_forward(&self, parent_dir: &InternedPath, link_path: &InternedPath) {
    let parent_norm = normalize_dir_path(parent_dir);
    let removed_target = self
      .directories
      .get_mut(&parent_norm)
      .and_then(|mut dw| dw.routes_mut().remove_outgoing_symlink(link_path));
    if let Some(target) = removed_target {
      self.detach_outgoing_symlink_target(parent_norm, target);
    }
  }

  #[inline(never)]
  pub(crate) fn detach_file_symlink_forwards_batch(
    &self,
    edges: Vec<(InternedPath, InternedPath)>,
  ) {
    for (parent_norm, target_file) in edges {
      let Some(target_owner) = DirectoryWatcher::owner(&target_file) else {
        continue;
      };
      let detach_parent = self.mutate_and_reset_if_unowned(&target_owner, |dw| {
        dw.routes_mut()
          .remove_entry_forward(&target_file, &parent_norm);
      });
      if detach_parent {
        self.absent_dws.remove(&target_owner);
        self.detach_parent_watch(&target_owner);
      }
    }
  }

  #[inline(never)]
  pub(crate) fn detach_dangling_symlink_forwards_batch(
    &self,
    edges: Vec<(InternedPath, InternedPath)>,
  ) {
    for (parent_norm, target_path) in edges {
      self
        .dangling_symlinks
        .remove_if_mut(&target_path, |_, parents| {
          parents.remove(&parent_norm);
          parents.is_empty()
        });
    }
  }

  #[inline(never)]
  fn demote_outgoing_dir_forwards_to_dangling(
    &self,
    parents: &[InternedPath],
    removed_target: &InternedPath,
  ) -> Option<SymlinkWatchTarget> {
    if self.is_closed() {
      return None;
    }
    let mut any_demoted = false;
    for parent in parents {
      let demoted = self.directories.get_mut(parent).is_some_and(|mut dw| {
        dw.nested_watching
          && dw
            .routes_mut()
            .demote_outgoing_dir_to_dangling(removed_target)
      });
      if demoted {
        self
          .dangling_symlinks
          .entry(removed_target.clone())
          .or_default()
          .insert(parent.clone());
        any_demoted = true;
      }
    }
    any_demoted
      .then(|| nearest_existing_dir(removed_target).map(SymlinkWatchTarget::DanglingAncestor))
      .flatten()
  }

  #[inline(never)]
  fn demote_outgoing_file_forward_to_dangling(
    &self,
    parent: &InternedPath,
    target_file: &InternedPath,
  ) -> Option<SymlinkWatchTarget> {
    if self.is_closed() {
      return None;
    }
    let demoted = self.directories.get_mut(parent).is_some_and(|mut dw| {
      dw.nested_watching
        && dw
          .routes_mut()
          .demote_outgoing_file_to_dangling(target_file)
    });
    if !demoted {
      return None;
    }
    self
      .dangling_symlinks
      .entry(target_file.clone())
      .or_default()
      .insert(parent.clone());
    nearest_existing_dir(target_file).map(SymlinkWatchTarget::DanglingAncestor)
  }

  pub(crate) fn cascade_detach_dir_forwards(
    &self,
    initial_edges: Vec<(InternedPath, InternedPath)>,
  ) {
    let mut stack = initial_edges;
    let mut detached_file_forwards = Vec::new();
    let mut detached_dangling_forwards = Vec::new();
    while let Some((parent, dir)) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        dw.detach_parent_context(&parent);
        if !dw.is_active_directory() {
          detach_parent = dw.take_watching_parent();
          let detached = dw.deactivate_nested();
          stack.extend(detached.dirs.into_iter().map(|sub| (norm.clone(), sub)));
          detached_file_forwards.extend(
            detached
              .files
              .into_iter()
              .map(|target| (norm.clone(), target)),
          );
          detached_dangling_forwards.extend(
            detached
              .dangling
              .into_iter()
              .map(|target| (norm.clone(), target)),
          );
          dw.reset_if_unowned().is_some()
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
    if !detached_file_forwards.is_empty() {
      self.detach_file_symlink_forwards_batch(detached_file_forwards);
    }
    if !detached_dangling_forwards.is_empty() {
      self.detach_dangling_symlink_forwards_batch(detached_dangling_forwards);
    }
  }

  pub(crate) fn handle_directory_removed(&self, root: &InternedPath) -> Vec<SymlinkWatchTarget> {
    self.clear_directory_tree(root, true)
  }

  pub(crate) fn handle_directory_not_dir(&self, root: &InternedPath) -> Vec<SymlinkWatchTarget> {
    self.clear_directory_tree(root, false)
  }

  pub(crate) fn clear_removed_subdirs(
    &self,
    subdirs: Vec<InternedPath>,
  ) -> Vec<SymlinkWatchTarget> {
    self.clear_directory_subtree_stack(subdirs)
  }

  fn clear_directory_tree(
    &self,
    root: &InternedPath,
    clear_parent_file: bool,
  ) -> Vec<SymlinkWatchTarget> {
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

  fn clear_directory_subtree_stack(&self, mut stack: Vec<InternedPath>) -> Vec<SymlinkWatchTarget> {
    let mut detached_forwards = Vec::new();
    let mut detached_file_forwards = Vec::new();
    let mut detached_dangling_forwards = Vec::new();
    let mut upstream_dir_links: Vec<(InternedPath, Vec<InternedPath>)> = Vec::new();
    let mut upstream_file_links: Vec<(InternedPath, InternedPath)> = Vec::new();
    let mut retained_absent_dirs: Vec<InternedPath> = Vec::new();
    while let Some(dir) = stack.pop() {
      let mut detach_parent = false;
      let mut non_lexical_parents = Vec::new();
      let mut retained_explicit = false;
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        let detached = dw.routes_mut().take_outgoing_symlinks();
        detached_forwards.extend(detached.dirs.into_iter().map(|sub| (dir.clone(), sub)));
        detached_file_forwards.extend(
          detached
            .files
            .into_iter()
            .map(|target| (dir.clone(), target)),
        );
        detached_dangling_forwards.extend(
          detached
            .dangling
            .into_iter()
            .map(|target| (dir.clone(), target)),
        );
        upstream_file_links.extend(dw.routes_mut().take_entry_forwards());
        dw.routes()
          .for_each_non_lexical_forward_parent(&dir, |parent| {
            non_lexical_parents.push(parent.clone());
          });
        dw.clear_parent_contexts();
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          retained_explicit = true;
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          detach_parent = dw.take_watching_parent();
          retained_explicit = dw.routes().has_any_subscriber();
          !dw.has_any_owner()
        }
      });
      if retained_explicit {
        retained_absent_dirs.push(dir.clone());
      }
      if !non_lexical_parents.is_empty() {
        upstream_dir_links.push((dir.clone(), non_lexical_parents));
      }
      if detach_parent {
        self.detach_parent_watch(&dir);
      }
    }
    let mut watch_targets = Vec::new();
    for removed_dir in retained_absent_dirs {
      if let Some(ancestor) = nearest_existing_dir(&removed_dir) {
        watch_targets.push(SymlinkWatchTarget::DanglingAncestor(ancestor));
      }
    }
    for (removed_target, parents) in upstream_dir_links {
      if let Some(target) = self.demote_outgoing_dir_forwards_to_dangling(&parents, &removed_target)
      {
        watch_targets.push(target);
      }
    }
    for (target_file, parent) in upstream_file_links {
      if let Some(target) = self.demote_outgoing_file_forward_to_dangling(&parent, &target_file) {
        watch_targets.push(target);
      }
    }
    if !detached_forwards.is_empty() {
      self.cascade_detach_dir_forwards(detached_forwards);
    }
    if !detached_file_forwards.is_empty() {
      self.detach_file_symlink_forwards_batch(detached_file_forwards);
    }
    if !detached_dangling_forwards.is_empty() {
      self.detach_dangling_symlink_forwards_batch(detached_dangling_forwards);
    }
    watch_targets
  }
}
