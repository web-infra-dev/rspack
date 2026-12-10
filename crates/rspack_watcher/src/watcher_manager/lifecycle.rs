use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{DirAttachOutcome, FileAttachOutcome, WatcherManager, normalize_dir_path, os_dir_path};
use crate::{
  FsEventKind,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  time::{disk_mtime, probe_directory},
};

impl WatcherManager {
  pub(crate) fn remove_file_subscription(
    &self,
    target: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
  ) {
    if let Some(dir) = DirectoryWatcher::owner(target)
      && let Some(mut dw) = self.directories.get_mut(&dir)
    {
      dw.remove_subscription(target, kind, logical_path);
    }
  }

  pub(crate) fn prune_file_record(&self, path: &InternedPath, removed_kind: WatcherSubKind) {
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
        && !dw.has_file_sub(path)
        && dw.has_missing_sub(path)
        && !below_context
        && !dw.is_active_directory()
      {
        dw.clear_file(path, |record| record.time = None);
      }
      dw.reset_if_unowned(&mut detach_parent)
    });
    if detach_parent {
      self.absent_dws.remove(&dir);
      self.detach_parent_watch(&dir);
    }
  }

  pub(crate) fn attach_directory(
    &self,
    target_dir: &InternedPath,
    logical_dir: &InternedPath,
    start_time: u64,
  ) -> DirAttachOutcome {
    let norm = normalize_dir_path(target_dir);
    let os_path = os_dir_path(&norm);
    let (is_dir, is_symlink, dir_mtime) = probe_directory(&os_path);
    let parent_has_missing = self.parent_has_missing_sub_for_logical(&norm, logical_dir);

    let (needs_initial_scan, mut events, nested_subdirs) = {
      let mut dw = self.watcher_mut(&norm);
      dw.add_subscription(&norm, WatcherSubKind::Directory, logical_dir, start_time);
      let turned_nested = dw.set_nested_watching(true);
      if dw.initial_scan || is_dir {
        dw.exists_on_disk = is_dir;
      }
      if dw.initial_scan {
        (true, Vec::new(), Vec::new())
      } else {
        let events = dw.collect_directory_attach_events(start_time, parent_has_missing, dir_mtime);
        let (rescan_self, nested_subdirs) =
          dw.nested_attach_plan(turned_nested, self.follow_symlinks);
        (rescan_self, events, nested_subdirs)
      }
    };
    events.retain(|(path, kind)| {
      *kind != FsEventKind::Remove || !self.exists_in_input_fs(path.as_ref())
    });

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
            .is_some_and(|dw| !dw.initial_scan && dw.exists_on_disk))
        .then(|| disk_mtime(&child_dir))
        .flatten();
        let (scan_child, child_events, next_children) = {
          let mut child = self.watcher_mut(&child_dir);
          let was_initial = child.initial_scan;
          let prev_exists = child.exists_on_disk;
          let turned_nested = child.set_nested_watching(true);
          child.parent_context = Some(p.clone());
          child.exists_on_disk = true;
          if was_initial || !prev_exists {
            (true, Vec::new(), Vec::new())
          } else {
            let child_events =
              child.collect_directory_attach_events(start_time, false, child_mtime);
            let (rescan_self, next_children) =
              child.nested_attach_plan(turned_nested, self.follow_symlinks);
            (rescan_self, child_events, next_children)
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
      .parent_watch_targets
      .insert(norm.clone());
    let attached = !self.is_closed()
      && self.directories.get_mut(norm).is_some_and(|mut dw| {
        if require_explicit && !dw.has_explicit_directory_sub() {
          return false;
        }
        dw.watching_parent = true;
        true
      });
    if !attached && require_explicit {
      self.detach_parent_watch(norm);
    }
    attached
  }

  pub(crate) fn remove_directory_subscription(
    &self,
    target_dir: &InternedPath,
    logical_dir: &InternedPath,
  ) {
    let norm = normalize_dir_path(target_dir);
    if let Some(mut dw) = self.directories.get_mut(&norm) {
      dw.remove_subscription(&norm, WatcherSubKind::Directory, logical_dir);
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
      let mut dw = self.watcher_mut(&child);
      dw.parent_context = Some(parent);
      dw.exists_on_disk = true;
      dw.set_nested_watching(true);
    }
    true
  }

  /// Prune an unwatched explicit directory after additions in the same batch
  /// have registered. When `defer_prune` is true, a zero-owner DW with a
  /// non-zero `last_watch_event` is kept alive until `prune_deferred` runs
  /// after newly added parent contexts finish scanning.
  pub(crate) async fn prune_directory(
    &self,
    dir: &InternedPath,
    defer_prune: bool,
  ) -> Option<InternedPath> {
    let norm = normalize_dir_path(dir);
    let (detach_parent, has_parent_context) = {
      let mut dw = self.directories.get_mut(&norm)?;
      if dw.has_explicit_directory_sub() {
        return None;
      }
      self.absent_dws.remove(&norm);
      (
        std::mem::take(&mut dw.watching_parent),
        dw.parent_context.is_some(),
      )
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
          if dw.directories.remove(&norm) {
            dw.directory_safe_times.remove(&norm);
          }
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
      if dw.set_nested_watching(false) {
        dw.context_files.clear();
      }
      dw.cancel_scan();
      removed_subdirs = dw.nested_child_dirs();
      if dw.has_any_owner() {
        return false;
      }
      if defer_prune && (dw.last_watch_event > 0 || dw.observed_dir_time.is_some()) {
        deferred = Some(norm.clone());
        return false;
      }
      let mut detach_unused = false;
      dw.reset_if_unowned(&mut detach_unused)
    });
    if !removed_subdirs.is_empty() {
      self.unsubscribe_parents(removed_subdirs);
    }
    deferred
  }

  pub(crate) fn prune_deferred(&self, candidates: Vec<InternedPath>) {
    for norm in candidates {
      let mut detach_parent = false;
      self.mutate_and_prune(&norm, &mut |dw| dw.reset_if_unowned(&mut detach_parent));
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
      dw.parent_watch_targets.remove(child);
      if !dw.nested_watching && !dw.has_file_or_missing_sub(child) {
        dw.files.remove(child);
      }
      dw.reset_if_unowned(&mut parent_detach)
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
        dw.parent_context = None;
        if !dw.has_explicit_directory_sub() {
          if dw.set_nested_watching(false) {
            dw.context_files.clear();
          }
          dw.cancel_scan();
          detach_parent = std::mem::take(&mut dw.watching_parent);
          let subdirs = dw.nested_child_dirs();
          stack.extend(subdirs);
          if !dw.has_any_owner() {
            let mut unused = false;
            dw.reset_if_unowned(&mut unused)
          } else {
            false
          }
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
        } else if dw.directories.remove(&root_norm) {
          dw.directory_safe_times.remove(&root_norm);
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
        dw.parent_context = None;
        if dw.has_explicit_directory_sub() {
          self.absent_dws.insert(dir.clone());
          false
        } else {
          dw.set_nested_watching(false);
          self.absent_dws.remove(&dir);
          detach_parent = std::mem::take(&mut dw.watching_parent);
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
      parent_dw.record_live_update(&norm);
      added
    };
    if self.is_closed() {
      return false;
    }
    {
      let mut child = self.watcher_mut(&norm);
      child.parent_context = Some(parent.clone());
      child.exists_on_disk = true;
      child.set_nested_watching(true);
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
    target: &InternedPath,
    kind: WatcherSubKind,
    logical_path: &InternedPath,
    start_time: u64,
  ) -> Option<FileAttachOutcome> {
    let dir = DirectoryWatcher::owner(target)?;
    let (needs_initial_scan, mut event) = {
      let mut dw = self.watcher_mut(&dir);
      dw.add_subscription(target, kind, logical_path, start_time);
      if dw.is_scanning() {
        let initial = dw.initial_scan;
        dw.request_scan_again(initial);
      }
      let needs_initial_scan = dw.initial_scan && !dw.is_scanning();
      let event = dw
        .check_target_on_attach(target, kind, logical_path, start_time)
        .map(|event_kind| (target.clone(), event_kind));
      (needs_initial_scan, event)
    };
    if matches!(event, Some((_, FsEventKind::Remove))) && self.exists_in_input_fs(target.as_ref())
    {
      event = None;
    }
    Some(FileAttachOutcome {
      dir,
      needs_initial_scan,
      event,
    })
  }
}
