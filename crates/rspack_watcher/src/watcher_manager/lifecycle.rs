use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{DirAttachOutcome, FileAttachOutcome, WatcherManager, normalize_dir_path, os_dir_path};
use crate::{
  FsEventKind,
  directory_watcher::{DirectoryWatcher, NestedAttachPlan, ScanMode, WatcherSubKind},
  paths::{LogicalPath, TargetPath, TargetRef},
  time::{disk_mtime, probe_directory},
};

impl WatcherManager {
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
    let mut detach_parent = false;
    self.mutate_and_prune(&dir, &mut |dw| {
      if removed_kind.is_file_level()
        && !dw.entry_subscribers().has_file(target)
        && dw.entry_subscribers().has_missing(target)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
      if let Some(reset) = dw.reset_if_unowned() {
        detach_parent = reset.detach_parent;
        true
      } else {
        false
      }
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn attach_directory(
    &self,
    target_dir: TargetRef<'_>,
    logical_dir: &LogicalPath,
    start_time: u64,
  ) -> DirAttachOutcome {
    let norm_target = target_dir.normalized_dir();
    let os_path = os_dir_path(norm_target.as_interned());
    let (is_dir, is_symlink, dir_mtime) = probe_directory(&os_path);
    let parent_has_missing =
      self.parent_has_missing_sub_for_logical(norm_target.as_ref(), logical_dir);
    let norm = norm_target.into_interned();

    let (needs_initial_scan, events, nested_subdirs) = {
      let mut dw = self.watcher_mut(&norm);
      dw.dir_subscribers_mut().add(logical_dir, start_time);
      let turned_nested = dw.set_nested_watching(true);
      if dw.scan().is_initial() || is_dir {
        dw.mark_exists_on_disk(is_dir);
      }
      if dw.scan().is_initial() {
        (true, Vec::new(), Vec::new())
      } else {
        let events = dw.collect_directory_attach_events(start_time, parent_has_missing, dir_mtime);
        match dw.nested_attach_plan(turned_nested, self.follow_symlinks) {
          NestedAttachPlan::None => (false, events, Vec::new()),
          NestedAttachPlan::RescanSelf => (true, events, Vec::new()),
          NestedAttachPlan::AttachSubdirs(nested_subdirs) => (false, events, nested_subdirs),
        }
      }
    };

    if is_dir {
      self.absent_dws.remove(&norm);
      if is_symlink {
        self.attach_symlink_parent_watch(&norm, false);
      }
    } else {
      self.absent_dws.insert(norm.clone());
    }

    DirAttachOutcome {
      norm,
      needs_initial_scan,
      events,
      nested_subdirs,
    }
  }

  pub(crate) fn attach_existing_nested_subdirs(
    &self,
    parent: &InternedPath,
    subdirs: Vec<InternedPath>,
    start_time: u64,
  ) -> (Vec<InternedPath>, Vec<(InternedPath, FsEventKind)>) {
    let mut dirs_to_scan = Vec::new();
    let mut events = Vec::new();
    let mut worklist = vec![(parent.clone(), subdirs)];

    while let Some((p, children)) = worklist.pop() {
      for child_dir in children {
        let child_mtime = (start_time > 1
          && self
            .directories
            .get(&child_dir)
            .is_some_and(|dw| !dw.scan().is_initial() && dw.exists_on_disk))
        .then(|| disk_mtime(&child_dir))
        .flatten();
        let (scan_child, child_events, next_children) = {
          let mut child = self.watcher_mut(&child_dir);
          let was_initial = child.scan().is_initial();
          let prev_exists = child.exists_on_disk;
          let turned_nested = child.attach_parent_context(p.clone());
          if was_initial || !prev_exists {
            (true, Vec::new(), Vec::new())
          } else {
            let child_events =
              child.collect_directory_attach_events(start_time, false, child_mtime);
            match child.nested_attach_plan(turned_nested, self.follow_symlinks) {
              NestedAttachPlan::None => (false, child_events, Vec::new()),
              NestedAttachPlan::RescanSelf => (true, child_events, Vec::new()),
              NestedAttachPlan::AttachSubdirs(next_children) => {
                (false, child_events, next_children)
              }
            }
          }
        };
        self.absent_dws.remove(&child_dir);
        events.extend(child_events);
        if scan_child {
          dirs_to_scan.push(child_dir);
        } else if !next_children.is_empty() {
          worklist.push((child_dir, next_children));
        }
      }
    }

    (dirs_to_scan, events)
  }

  pub(crate) fn attach_symlink_parent_watch(
    &self,
    norm: &InternedPath,
    require_explicit: bool,
  ) -> bool {
    let Some(parent) = DirectoryWatcher::owner(norm) else {
      return true;
    };
    self
      .watcher_mut(&parent)
      .add_parent_watch_target(norm.clone());
    let attached = !self.is_closed()
      && self.directories.get_mut(norm).is_some_and(|mut dw| {
        if require_explicit && !dw.has_explicit_directory_sub() {
          return false;
        }
        dw.mark_watching_parent();
        true
      });
    if !attached && require_explicit {
      self.detach_parent_watch(norm);
    }
    attached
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

  async fn demote_to_ancestor(&self, norm: &InternedPath, has_parent_context: bool) -> bool {
    let mut chain = Vec::new();
    let mut current = norm.clone();
    loop {
      let Some(parent) = DirectoryWatcher::owner(&current) else {
        return false;
      };
      let parent_active = self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.is_active_directory());
      let skip_ignore_check = has_parent_context && parent_active && current == *norm;
      if !skip_ignore_check && self.is_ignored_path(current.as_ref()).await {
        return false;
      }
      let os_path = os_dir_path(&current);
      let Ok(meta) = std::fs::symlink_metadata(&*os_path) else {
        return false;
      };
      let is_dir = if meta.file_type().is_symlink() {
        self.follow_symlinks && os_path.is_dir()
      } else {
        meta.is_dir()
      };
      if !is_dir {
        return false;
      }
      let birthtime = meta
        .created()
        .ok()
        .or_else(|| meta.modified().ok())
        .unwrap_or(SystemTime::UNIX_EPOCH);
      chain.push((parent.clone(), current, birthtime));
      if parent_active {
        break;
      }
      current = parent;
    }
    for (parent, child, birthtime) in chain.into_iter().rev() {
      self
        .watcher_mut(&parent)
        .set_directory(&child, birthtime, None, true);
      self.watcher_mut(&child).attach_parent_context(parent);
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
      if self.demote_to_ancestor(&norm, has_parent_context).await {
        return None;
      }
      if std::fs::symlink_metadata(os_dir_path(&norm).as_ref()).is_err() {
        self.handle_directory_removed(&norm);
        return None;
      }
      if let Some(parent) = DirectoryWatcher::owner(&norm) {
        self.update_watcher(&parent, |dw| {
          dw.remove_subdir(&norm);
        });
      }
      self.unsubscribe_parents(vec![norm]);
      return None;
    }

    let mut removed_subdirs = Vec::new();
    let mut deferred = None;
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
      dw.reset_if_unowned().is_some()
    });
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| {
        if let Some(reset) = dw.reset_if_unowned() {
          detach_parent = reset.detach_parent;
          true
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
      }
    }
  }

  pub(crate) fn detach_parent_watch(&self, child: &InternedPath) {
    let Some(parent) = DirectoryWatcher::owner(child) else {
      return;
    };
    let mut parent_detach = false;
    self.mutate_and_prune(&parent, &mut |dw| {
      dw.detach_parent_watch_target(child);
      if let Some(reset) = dw.reset_if_unowned() {
        parent_detach = reset.detach_parent;
        true
      } else {
        false
      }
    });
    if parent_detach {
      self.detach_parent_watch(&parent);
    }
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
          detach_parent = dw.take_watching_parent();
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          dw.reset_if_unowned().is_some()
        } else {
          false
        }
      });
      if detach_parent {
        self.detach_parent_watch(&norm);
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
    if let Some(parent) = DirectoryWatcher::owner(&root_norm) {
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
      self.mutate_and_prune(&dir, &mut |dw| {
        let subdirs = dw.on_directory_removed();
        stack.extend(subdirs);
        dw.clear_parent_context();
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
    }
  }

  pub(crate) fn record_discovered_directory(
    &self,
    dir: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    initial: bool,
  ) -> bool {
    if self.is_closed() {
      return false;
    }
    let norm = normalize_dir_path(dir);
    let Some(parent) = DirectoryWatcher::owner(&norm) else {
      return false;
    };
    let added = {
      let Some(mut parent_dw) = self.directories.get_mut(&parent) else {
        return false;
      };
      if !parent_dw.nested_watching {
        return false;
      }
      let added = parent_dw.set_directory(&norm, birthtime, mtime, initial);
      parent_dw.scan_mut().record_live_update(&norm);
      added
    };
    if self.is_closed() {
      return false;
    }
    {
      self
        .watcher_mut(&norm)
        .attach_parent_context(parent.clone());
    }
    let parent_still_valid = !self.is_closed()
      && self
        .directories
        .get(&parent)
        .is_some_and(|dw| dw.nested_watching && dw.directories.contains(&norm));
    if !parent_still_valid {
      self.unsubscribe_parents(vec![norm]);
      return false;
    }
    self.absent_dws.remove(&norm);
    added
  }

  pub(crate) fn attach_file(
    &self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_time: u64,
  ) -> Option<FileAttachOutcome> {
    let target_path = target.as_interned();
    let dir = DirectoryWatcher::owner(target_path)?;
    let mut dw = self.watcher_mut(&dir);
    dw.entry_subscribers_mut()
      .add(target, kind, logical_path, start_time);
    if dw.scan().is_scanning() {
      let mode = ScanMode::from_initial(dw.scan().is_initial());
      dw.scan_mut().request_again(mode);
    }
    let needs_initial_scan = dw.scan().needs_initial_scan();
    let event = dw
      .check_target_on_attach(target, kind, logical_path, start_time)
      .map(|event_kind| (target_path.clone(), event_kind));
    Some(FileAttachOutcome {
      dir,
      needs_initial_scan,
      event,
    })
  }
}
