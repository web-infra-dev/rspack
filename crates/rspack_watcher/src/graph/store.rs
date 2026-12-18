use rspack_paths::{InternedPath, InternedPathMap, InternedPathSet};
use rspack_util::fx_hash::FxHashSet;
use slotmap::SlotMap;

use super::{
  dir_node::DirNode,
  types::{
    ChildDirState, DirId, FileLinkTarget, SubConsumer, SubId, SubTarget, Subscription,
    SymlinkFileBinding,
  },
};
use crate::{
  link_resolver::FileLink,
  paths::{LogicalPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
  time::{FileRecord, probe_directory},
};

/// Single-threaded graph state owning all [`DirNode`]s and [`Subscription`] edges.
pub(crate) struct DirGraph {
  pub(crate) dirs: SlotMap<DirId, DirNode>,
  pub(crate) dir_by_path: InternedPathMap<DirId>,
  pub(crate) subs: SlotMap<SubId, Subscription>,
  pub(crate) absent_dirs: FxHashSet<DirId>,
  pub(crate) swept_absent_subtrees: InternedPathSet,
  ancestor_dir_counts: InternedPathMap<usize>,
  pub(crate) follow_symlinks: bool,
}

impl DirGraph {
  pub(crate) fn new(follow_symlinks: bool) -> Self {
    Self {
      dirs: SlotMap::with_key(),
      dir_by_path: InternedPathMap::default(),
      subs: SlotMap::with_key(),
      absent_dirs: FxHashSet::default(),
      swept_absent_subtrees: InternedPathSet::default(),
      ancestor_dir_counts: InternedPathMap::default(),
      follow_symlinks,
    }
  }

  fn record_ancestor_dir_insert(&mut self, norm: &InternedPath) {
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      *self.ancestor_dir_counts.entry(key).or_insert(0) += 1;
    }
  }

  fn record_ancestor_dir_remove(&mut self, norm: &InternedPath) {
    for ancestor in norm.ancestors().skip(1) {
      let key = normalize_dir_path(&InternedPath::from(ancestor));
      if let Some(count) = self.ancestor_dir_counts.get_mut(&key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
          self.ancestor_dir_counts.remove(&key);
          self.swept_absent_subtrees.remove(&key);
        }
      }
    }
  }

  pub(crate) fn get_dir_id(&self, path: &InternedPath) -> Option<DirId> {
    self.dir_by_path.get(&normalize_dir_path(path)).copied()
  }

  pub(crate) fn get_dir(&self, path: &InternedPath) -> Option<&DirNode> {
    let id = self.get_dir_id(path)?;
    self.dirs.get(id)
  }

  pub(crate) fn get_dir_mut(&mut self, path: &InternedPath) -> Option<&mut DirNode> {
    let id = self.get_dir_id(path)?;
    self.dirs.get_mut(id)
  }

  pub(crate) fn contains_dir(&self, path: &InternedPath) -> bool {
    self.get_dir_id(path).is_some()
  }

  pub(crate) fn get_or_create_dir(
    &mut self,
    path: &InternedPath,
    hint: Option<(bool, bool)>,
  ) -> (DirId, bool) {
    let norm = normalize_dir_path(path);
    if let Some(&id) = self.dir_by_path.get(&norm) {
      return (id, false);
    }

    let (exists, is_symlink_dir) = hint.unwrap_or_else(|| {
      let (is_dir, is_sym, _) = probe_directory(os_dir_path(&norm).as_ref());
      (is_dir, is_sym)
    });

    let id = self
      .dirs
      .insert_with_key(|id| DirNode::new(id, norm.clone(), exists, is_symlink_dir));
    self.dir_by_path.insert(norm.clone(), id);
    self.record_ancestor_dir_insert(&norm);
    (id, true)
  }

  pub(crate) fn add_entry_sub(
    &mut self,
    dir_path: &InternedPath,
    entry_path: InternedPath,
    start_time: u64,
    consumer: SubConsumer,
  ) -> (DirId, SubId) {
    let (dir_id, _) = self.get_or_create_dir(dir_path, None);
    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::Entry(entry_path.clone()),
      start_time,
      consumer,
      closed: false,
    });
    let dw = &mut self.dirs[dir_id];
    dw.refs += 1;
    dw.entry_subs.entry(entry_path).or_default().push(sub_id);
    (dir_id, sub_id)
  }

  pub(crate) fn add_dir_sub(
    &mut self,
    dir_path: &InternedPath,
    start_time: u64,
    depth: u32,
    consumer: SubConsumer,
    hint: Option<(bool, bool)>,
  ) -> (DirId, SubId, bool) {
    let norm = normalize_dir_path(dir_path);
    let (dir_id, _) = self.get_or_create_dir(&norm, hint);
    let sub_id = self.subs.insert(Subscription {
      dir: dir_id,
      target: SubTarget::SelfDir { depth },
      start_time,
      consumer,
      closed: false,
    });
    let mut closed_subs = Vec::new();
    let turned_nested = {
      let dw = &mut self.dirs[dir_id];
      dw.refs += 1;
      dw.self_subs.push(sub_id);
      dw.recompute_nesting(&self.subs, &mut closed_subs)
    };
    self.close_subs(closed_subs);
    (dir_id, sub_id, turned_nested)
  }

  /// Marks and removes a subscription edge from its owning `DirNode` without
  /// tearing down zero-ref `DirNode`s or cascading `recompute_nesting` yet.
  pub(crate) fn detach_sub_deferred(&mut self, sub_id: SubId) {
    let Some(mut sub) = self.subs.remove(sub_id) else {
      return;
    };
    sub.closed = true;
    let Some(dw) = self.dirs.get_mut(sub.dir) else {
      return;
    };
    dw.refs = dw.refs.saturating_sub(1);
    match sub.target {
      SubTarget::SelfDir { .. } => {
        if let Some(pos) = dw.self_subs.iter().position(|&id| id == sub_id) {
          dw.self_subs.swap_remove(pos);
        }
      }
      SubTarget::Entry(entry) => {
        if let Some(list) = dw.entry_subs.get_mut(&entry) {
          if let Some(pos) = list.iter().position(|&id| id == sub_id) {
            list.swap_remove(pos);
          }
          if list.is_empty() {
            dw.entry_subs.remove(&entry);
          }
        }
      }
    }
  }

  pub(crate) fn close_sub(&mut self, sub_id: SubId) {
    self.close_subs(vec![sub_id]);
  }

  pub(crate) fn close_subs(&mut self, mut stack: Vec<SubId>) {
    while let Some(sub_id) = stack.pop() {
      let Some(mut sub) = self.subs.remove(sub_id) else {
        continue;
      };
      sub.closed = true;
      let dir_id = sub.dir;
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        continue;
      };
      dw.refs = dw.refs.saturating_sub(1);
      let mut is_self_dir = false;
      match &sub.target {
        SubTarget::SelfDir { .. } => {
          is_self_dir = true;
          if let Some(pos) = dw.self_subs.iter().position(|&id| id == sub_id) {
            dw.self_subs.swap_remove(pos);
          }
        }
        SubTarget::Entry(entry) => {
          if let Some(list) = dw.entry_subs.get_mut(entry) {
            if let Some(pos) = list.iter().position(|&id| id == sub_id) {
              list.swap_remove(pos);
            }
            if list.is_empty() {
              dw.entry_subs.remove(entry);
            }
          }
          if matches!(sub.consumer, SubConsumer::ParentGuard { .. })
            && !dw.nested_watching
            && !dw.has_entry_sub(&self.subs, entry)
          {
            dw.files.remove(entry);
          }
        }
      }
      if is_self_dir {
        dw.recompute_nesting(&self.subs, &mut stack);
      }
      let refs = self.dirs[dir_id].refs;
      if refs == 0 {
        self.teardown_dir(dir_id, &mut stack);
      } else {
        self.maybe_release_parent_guard(dir_id, &mut stack);
      }
    }
  }

  pub(crate) fn teardown_dir(&mut self, dir_id: DirId, close_stack: &mut Vec<SubId>) {
    let Some(mut dw) = self.dirs.remove(dir_id) else {
      return;
    };
    self.dir_by_path.remove(&dw.path);
    self.absent_dirs.remove(&dir_id);
    self.record_ancestor_dir_remove(&dw.path);
    if !self.has_descendant_dir(&dw.path) {
      self.swept_absent_subtrees.remove(&dw.path);
    }
    dw.scan.cancel();
    if let Some(guard) = dw.parent_guard.take() {
      close_stack.push(guard);
    }
    for (_, state) in dw.directories.drain() {
      if let ChildDirState::Nested { sub } = state {
        close_stack.push(sub);
      }
    }
    for (_, binding) in dw.symlink_file_targets.drain() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target {
        close_stack.push(sub);
      }
    }
    for sub_id in dw
      .self_subs
      .into_iter()
      .chain(dw.entry_subs.into_values().flatten())
    {
      if let Some(sub) = self.subs.get_mut(sub_id) {
        sub.closed = true;
      }
      self.subs.remove(sub_id);
    }
  }

  pub(crate) fn teardown_if_unreferenced(&mut self, dir_id: DirId) {
    if self.dirs.get(dir_id).is_some_and(|dw| dw.refs == 0) {
      let mut stack = Vec::new();
      self.teardown_dir(dir_id, &mut stack);
      self.close_subs(stack);
    }
  }

  /// Attaches a `ParentGuard` edge in the parent directory ONLY when `gone == true`
  /// (absent directory) or when watching a non-followed symlink directory.
  /// Never attaches on `EACCES` (`gone == false`) for non-symlink directories.
  pub(crate) fn attach_parent_guard(&mut self, child_id: DirId, gone: bool) {
    let Some(child_dw) = self.dirs.get(child_id) else {
      return;
    };
    if child_dw.parent_guard.is_some() {
      return;
    }
    if !gone && !(child_dw.is_symlink_dir && !self.follow_symlinks) {
      return;
    }
    let child_path = child_dw.path.clone();
    let Some(parent_path) = owner_path(&child_path) else {
      return;
    };
    if parent_path == child_path {
      return;
    }
    let (_, guard_sub) = self.add_entry_sub(
      &parent_path,
      child_path,
      1,
      SubConsumer::ParentGuard {
        child_dir: child_id,
      },
    );
    if let Some(child_dw) = self.dirs.get_mut(child_id) {
      child_dw.parent_guard = Some(guard_sub);
    } else {
      self.close_sub(guard_sub);
    }
  }

  pub(crate) fn maybe_release_parent_guard(
    &mut self,
    child_id: DirId,
    close_stack: &mut Vec<SubId>,
  ) {
    let Some(dw) = self.dirs.get(child_id) else {
      return;
    };
    let Some(guard_sub) = dw.parent_guard else {
      return;
    };
    let no_external = !dw.has_any_external_sub(&self.subs);
    let inactive_dir = !dw.is_active_directory(&self.subs);
    let recovered_real_dir = dw.exists_on_disk && !(dw.is_symlink_dir && !self.follow_symlinks);
    if !no_external && !inactive_dir && !recovered_real_dir {
      return;
    }
    if let Some(dw) = self.dirs.get_mut(child_id) {
      dw.parent_guard = None;
    }
    close_stack.push(guard_sub);
  }

  pub(crate) fn release_parent_guard_now(&mut self, child_id: DirId) {
    let Some(guard_sub) = self
      .dirs
      .get_mut(child_id)
      .and_then(|dw| dw.parent_guard.take())
    else {
      return;
    };
    self.close_sub(guard_sub);
  }

  pub(crate) fn attach_nested_child(
    &mut self,
    parent_id: DirId,
    child_norm: &InternedPath,
    start_time: u64,
  ) -> Option<(DirId, bool, bool, bool)> {
    if !self.dirs.contains_key(parent_id) {
      return None;
    }
    let existing_child_sub = self.dirs[parent_id]
      .directories
      .get(child_norm)
      .and_then(|state| match state {
        ChildDirState::Nested { sub } => Some(*sub),
        ChildDirState::KnownOnly => None,
      })
      .filter(|&sub_id| {
        self
          .subs
          .get(sub_id)
          .is_some_and(|s| !s.closed && self.dirs.get(s.dir).is_some_and(|d| &d.path == child_norm))
      });

    if let Some(sub_id) = existing_child_sub {
      let child_id = self.subs[sub_id].dir;
      let child = &mut self.dirs[child_id];
      let prev_exists = child.exists_on_disk;
      let was_initial = child.scan.is_initial();
      child.exists_on_disk = true;
      self.absent_dirs.remove(&child_id);
      let mut close_stack = Vec::new();
      self.maybe_release_parent_guard(child_id, &mut close_stack);
      self.close_subs(close_stack);
      self.clear_swept_absent_ancestors(child_norm);
      return Some((child_id, was_initial, prev_exists, false));
    }

    let (prev_exists, was_initial) = self
      .get_dir(child_norm)
      .map_or((true, true), |dw| (dw.exists_on_disk, dw.scan.is_initial()));
    let (child_id, sub_id, turned_nested) = self.add_dir_sub(
      child_norm,
      start_time,
      u32::MAX,
      SubConsumer::NestedChild {
        parent_dir: parent_id,
      },
      Some((true, false)),
    );
    if let Some(child) = self.dirs.get_mut(child_id) {
      child.exists_on_disk = true;
    }
    self.absent_dirs.remove(&child_id);
    let mut close_stack = Vec::new();
    self.maybe_release_parent_guard(child_id, &mut close_stack);
    self.close_subs(close_stack);
    self.clear_swept_absent_ancestors(child_norm);
    if let Some(parent) = self.dirs.get_mut(parent_id) {
      parent
        .directories
        .insert(child_norm.clone(), ChildDirState::Nested { sub: sub_id });
    }
    Some((child_id, was_initial, prev_exists, turned_nested))
  }

  pub(crate) fn update_symlink_file_target(
    &mut self,
    link_dir: DirId,
    link_path: &InternedPath,
    is_symlink: bool,
    next: Option<FileLink>,
  ) -> Option<InternedPath> {
    let nested = self.dirs.get(link_dir).is_some_and(|dw| dw.nested_watching);
    let next = next.filter(|_| nested);

    if let Some(dw) = self.dirs.get_mut(link_dir)
      && let Some(link) = &next
      && let Some(existing) = dw.symlink_file_targets.get_mut(link_path)
      && existing.target.matches_file_link(link)
    {
      let was_missing = std::mem::take(&mut existing.target_missing);
      let watch_owner = existing.target.watched_path().and_then(owner_path);
      if was_missing {
        dw.clear_file(link_path, FileRecord::clear_present);
      }
      return watch_owner;
    }

    let removed = self
      .dirs
      .get_mut(link_dir)
      .and_then(|dw| dw.symlink_file_targets.remove(link_path));
    if let Some(old) = &removed
      && let FileLinkTarget::Watched { sub, .. } = old.target
    {
      self.close_sub(sub);
    }

    let Some(next_link) = next else {
      if removed.is_some_and(|old| !is_symlink || !old.target_missing)
        && let Some(dw) = self.dirs.get_mut(link_dir)
      {
        dw.clear_file(link_path, FileRecord::clear_present);
      }
      return None;
    };

    match next_link {
      FileLink::Ignored(p) => {
        if let Some(dw) = self.dirs.get_mut(link_dir) {
          dw.symlink_file_targets.insert(
            link_path.clone(),
            SymlinkFileBinding {
              target: FileLinkTarget::Ignored(p),
              target_missing: false,
            },
          );
          dw.clear_file(link_path, FileRecord::clear_present);
        }
        None
      }
      FileLink::Resolved(real_path) => {
        let target_owner = owner_path(&real_path)?;
        let (_, sub) = self.add_entry_sub(
          &target_owner,
          real_path.clone(),
          0,
          SubConsumer::SymlinkFileTarget {
            link_dir,
            link_path: link_path.clone(),
          },
        );
        if let Some(dw) = self.dirs.get_mut(link_dir) {
          dw.symlink_file_targets.insert(
            link_path.clone(),
            SymlinkFileBinding {
              target: FileLinkTarget::Watched { real_path, sub },
              target_missing: false,
            },
          );
          dw.clear_file(link_path, FileRecord::clear_present);
          Some(target_owner)
        } else {
          self.close_sub(sub);
          None
        }
      }
    }
  }

  pub(crate) fn symlink_file_aliases(&self, target: &InternedPath) -> Vec<InternedPath> {
    let Some(target_owner) = owner_path(target) else {
      return Vec::new();
    };
    let Some(dw) = self.get_dir(&target_owner) else {
      return Vec::new();
    };
    let Some(list) = dw.entry_subs.get(target) else {
      return Vec::new();
    };
    list
      .iter()
      .filter_map(|&id| self.subs.get(id))
      .filter(|s| !s.closed)
      .filter_map(|s| match &s.consumer {
        SubConsumer::SymlinkFileTarget {
          link_dir,
          link_path,
        } => self.dirs.contains_key(*link_dir).then(|| link_path.clone()),
        _ => None,
      })
      .collect()
  }

  pub(crate) fn symlink_file_watch_dirs(&self) -> InternedPathSet {
    self
      .subs
      .values()
      .filter(|s| !s.closed && matches!(s.consumer, SubConsumer::SymlinkFileTarget { .. }))
      .filter_map(|s| self.dirs.get(s.dir))
      .map(|dw| dw.path.clone())
      .collect()
  }

  pub(crate) fn dir_symlink_file_watch_dirs(&self, dir_id: DirId) -> Vec<InternedPath> {
    let Some(dw) = self.dirs.get(dir_id) else {
      return Vec::new();
    };
    dw.symlink_file_targets
      .values()
      .filter_map(|b| b.target.watched_path())
      .filter_map(owner_path)
      .collect()
  }

  pub(crate) fn has_descendant_dir(&self, norm: &InternedPath) -> bool {
    self.ancestor_dir_counts.contains_key(norm)
  }

  pub(crate) fn collect_descendant_dirs(&self, root: &InternedPath) -> Vec<InternedPath> {
    if !self.has_descendant_dir(root) {
      return Vec::new();
    }
    self
      .dirs
      .values()
      .filter(|dw| &dw.path != root && dw.path.starts_with(root))
      .map(|dw| dw.path.clone())
      .collect()
  }

  pub(crate) fn is_subtree_swept(&self, norm: &InternedPath) -> bool {
    if self.swept_absent_subtrees.is_empty() {
      return false;
    }
    norm.ancestors().any(|ancestor| {
      self
        .swept_absent_subtrees
        .contains(&normalize_dir_path(&InternedPath::from(ancestor)))
    })
  }

  pub(crate) fn mark_subtree_swept(&mut self, norm: &InternedPath) {
    if self.contains_dir(norm) || self.has_descendant_dir(norm) {
      self.swept_absent_subtrees.insert(norm.clone());
    }
  }

  pub(crate) fn clear_swept_absent_ancestors(&mut self, path: &InternedPath) {
    if self.swept_absent_subtrees.is_empty() {
      return;
    }
    for ancestor in path.ancestors() {
      self
        .swept_absent_subtrees
        .remove(&normalize_dir_path(&InternedPath::from(ancestor)));
    }
  }

  pub(crate) fn min_ancestor_dir_start_time(&self, start_id: DirId) -> Option<u64> {
    let mut min_start = None::<u64>;
    let mut current = Some(start_id);
    let mut steps = 0usize;
    let mut visited: Option<FxHashSet<DirId>> = None;
    while let Some(dir_id) = current {
      let Some(dw) = self.dirs.get(dir_id) else {
        break;
      };
      if steps >= 64 && !visited.get_or_insert_default().insert(dir_id) {
        break;
      }
      if let Some(st) = dw.min_directory_start_time(&self.subs) {
        min_start = Some(min_start.map_or(st, |prev| prev.min(st)));
      }
      current = dw.parent_context_dir(&self.subs);
      steps += 1;
    }
    min_start
  }

  pub(crate) fn active_nested_directories(&self) -> Vec<InternedPath> {
    self
      .dirs
      .values()
      .filter(|dw| {
        dw.nested_watching && dw.exists_on_disk && !dw.has_explicit_directory_sub(&self.subs)
      })
      .map(|dw| dw.path.clone())
      .collect()
  }

  pub(crate) fn parent_missing_logical_paths(&self, norm: &InternedPath) -> InternedPathSet {
    owner_path(norm)
      .and_then(|parent| self.get_dir(&parent))
      .map_or_else(InternedPathSet::default, |dw| {
        dw.missing_logical_paths(&self.subs, norm)
      })
  }

  pub(crate) fn parent_has_missing_sub_for_logical(
    &self,
    norm: TargetRef<'_>,
    logical_dir: &LogicalPath,
  ) -> bool {
    owner_path(norm.as_interned())
      .and_then(|parent| self.get_dir(&parent))
      .is_some_and(|dw| {
        dw.has_missing_for_normalized_logical(&self.subs, norm.as_interned(), logical_dir)
      })
  }

  pub(crate) fn file_link_subscribers(&self, path: &InternedPath) -> FxHashSet<LogicalPath> {
    let mut files = FxHashSet::default();
    if let Some(parent) = owner_path(path)
      && let Some(dw) = self.get_dir(&parent)
    {
      files.extend(dw.file_logical_paths(&self.subs, path));
    }
    let norm = normalize_dir_path(path);
    let descendants = self.collect_descendant_dirs(&norm);
    for dir in std::iter::once(&norm).chain(&descendants) {
      if let Some(dw) = self.get_dir(dir) {
        files.extend(dw.all_file_logical_paths(&self.subs));
      }
    }
    files
  }

  pub(crate) fn clear_directory_tree(&mut self, root: &InternedPath, clear_parent_file: bool) {
    let root_norm = normalize_dir_path(root);
    self.clear_directory_subtree_stack(vec![root_norm.clone()]);
    if let Some(parent) = owner_path(&root_norm) {
      let mut closed = Vec::new();
      if let Some(parent_dw) = self.get_dir_mut(&parent) {
        if clear_parent_file {
          parent_dw.set_missing(&root_norm, true, &mut closed);
        } else {
          parent_dw.remove_subdir(&root_norm, &mut closed);
        }
        let parent_id = parent_dw.id;
        self.close_subs(closed);
        self.teardown_if_unreferenced(parent_id);
      }
    }
  }

  pub(crate) fn clear_directory_subtree_stack(&mut self, mut stack: Vec<InternedPath>) {
    let mut all_close_subs = Vec::new();
    let mut touched = Vec::new();
    let mut visited = FxHashSet::default();

    while let Some(dir) = stack.pop() {
      let norm = normalize_dir_path(&dir);
      let Some(dir_id) = self.get_dir_id(&norm) else {
        continue;
      };
      if !visited.insert(dir_id) {
        continue;
      }
      let subdirs = self.dirs[dir_id].on_directory_removed(&mut all_close_subs);
      stack.extend(subdirs);

      // Detach incoming `NestedChild` edges now that the directory is gone.
      for &id in &self.dirs[dir_id].self_subs {
        if self
          .subs
          .get(id)
          .is_some_and(|s| !s.closed && matches!(s.consumer, SubConsumer::NestedChild { .. }))
        {
          all_close_subs.push(id);
        }
      }
      touched.push(dir_id);
    }

    self.close_subs(all_close_subs);
    for dir_id in touched {
      if let Some(dw) = self.dirs.get(dir_id) {
        if dw.has_explicit_directory_sub(&self.subs) {
          self.absent_dirs.insert(dir_id);
          self.attach_parent_guard(dir_id, true);
        } else {
          self.absent_dirs.remove(&dir_id);
          self.release_parent_guard_now(dir_id);
          self.teardown_if_unreferenced(dir_id);
        }
      }
    }
  }
}
