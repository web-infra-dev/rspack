use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  engine::WatcherEngine,
  messages::EngineMsg,
  types::{
    ChangeKind, DirEffect, DirEvent, DirId, DirNotifications, FileLink, LiveStatFlags, SubConsumer,
    SubId,
  },
};
use crate::{
  paths::{normalize_dir_path, os_dir_path},
  scan::ScanMode,
  time::probe_directory,
};

pub(crate) fn is_path_missing_error(err: &std::io::Error) -> bool {
  matches!(
    err.kind(),
    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
  )
}

impl WatcherEngine {
  pub(crate) fn attach_parent_guard(&mut self, child_id: DirId, gone: bool) {
    let Some(child_dw) = self.dirs.get(child_id) else {
      return;
    };
    if child_dw.parent_guard.is_some() {
      if gone {
        self.spawn_check_parent_directory(child_id);
      }
      return;
    }
    let child_path = child_dw.path.clone();
    let Some(parent_path) = DirNode::owner_path(&child_path) else {
      return;
    };
    if parent_path == child_path {
      return;
    }
    let guard_sub = self.watch_entry(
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
      return;
    }
    if gone {
      self.spawn_check_parent_directory(child_id);
    }
  }

  pub(crate) fn maybe_release_parent_guard(&mut self, child_id: DirId) {
    let Some(dw) = self.dirs.get(child_id) else {
      return;
    };
    let Some(guard_sub) = dw.parent_guard else {
      return;
    };
    if !dw.exists || dw.os_watch.is_none() {
      return;
    }
    if dw.is_symlink_dir && !self.follow_symlinks {
      return;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if !dw.has_any_external_sub(&self.subs) {
      return;
    }
    if let Some(dw) = self.dirs.get_mut(child_id) {
      dw.parent_guard = None;
    }
    self.close_sub(guard_sub);
  }

  fn guarded_parent(&self, child_id: DirId) -> Option<&DirNode> {
    let child = self.dirs.get(child_id)?;
    let guard = self.subs.get(child.parent_guard?)?;
    if child.exists || !guard.is_active() || self.unreadable_dirs.contains(&child_id) {
      return None;
    }
    self.dirs.get(guard.dir).filter(|parent| parent.exists)
  }

  fn spawn_check_parent_directory(&self, child_id: DirId) {
    let Some(parent) = self.guarded_parent(child_id) else {
      return;
    };
    let path = &self.dirs[child_id].path;
    if parent.scan.is_initial() || !parent.lists_entry(path) {
      return;
    }
    let child_path = path.clone();
    let tx = self.engine_tx.clone();
    super::spawn_detached(async move {
      let (is_dir, is_missing) = super::run_blocking(move || {
        let os_path = os_dir_path(&child_path);
        match std::fs::metadata(&*os_path) {
          Ok(meta) => (meta.is_dir(), false),
          Err(_) => (
            false,
            matches!(
              std::fs::symlink_metadata(&*os_path),
              Err(err) if is_path_missing_error(&err)
            ),
          ),
        }
      })
      .await
      .unwrap_or((false, false));
      tx.send(EngineMsg::ParentChecked {
        child_id,
        is_dir,
        is_missing,
      });
    });
  }

  pub(super) fn apply_parent_check(&mut self, child_id: DirId, is_dir: bool, is_missing: bool) {
    let Some(parent) = self.guarded_parent(child_id) else {
      return;
    };
    let parent_id = parent.id;
    let path = self.dirs[child_id].path.clone();
    if (is_missing || is_dir) && parent.lists_entry(&path) {
      self.remove_parent_entry(parent_id, &path, false);
    }
    if is_dir {
      // Let the parent attach the replacement through the new entry.
      self.request_live_entry_stat_with_flags(
        parent_id,
        path,
        LiveStatFlags {
          appeared: true,
          dir_notifications: DirNotifications::TransitionsOnly,
          ..Default::default()
        },
      );
    }
  }

  pub(super) fn retire_replaced_directory(
    &mut self,
    parent: DirId,
    path: &InternedPath,
    suppress_dir_events: bool,
  ) -> bool {
    // The parent may already list the new directory when a file removal arrives.
    let child_observed_removal = self
      .dir_by_path
      .get(path)
      .and_then(|&child| self.guarded_parent(child))
      .is_some_and(|owner| owner.id == parent && owner.directories.contains_key(path));
    if !self.sweep_existing_subtree(path, false) && !child_observed_removal {
      return false;
    }
    self.remove_parent_entry(parent, path, suppress_dir_events);
    true
  }

  fn remove_parent_entry(&mut self, parent: DirId, path: &InternedPath, suppress_dir_events: bool) {
    let Some(owner) = self.dirs.get_mut(parent) else {
      return;
    };
    let mut events = Vec::new();
    let mut effects = Vec::new();
    owner.scan.record_live_update(path);
    owner.set_missing(path, false, &mut events, &mut effects);
    if suppress_dir_events {
      events.retain(|ev| !matches!(ev, DirEvent::DirChanged { .. }));
    }
    self.dispatch_queue.extend(events);
    self.apply_effects(effects);
  }

  pub(crate) fn enter_absent_state(&mut self, dir_id: DirId, gone: bool) {
    if let Some(dw) = self.dirs.get_mut(dir_id) {
      dw.exists = false;
      if let Some(os_id) = dw.os_watch.take() {
        self.event_source.release(os_id);
      }
      self.set_dir_unreadable(dir_id, !gone);
    }
    self.attach_parent_guard(dir_id, gone);
  }

  /// Recovers any unreadable directory at or below `changed_dir` after a native OS event.
  pub(crate) fn recover_unreadable_under(&mut self, changed_dir: &InternedPath) {
    if self.unreadable_dirs.is_empty() {
      return;
    }
    let norm = normalize_dir_path(changed_dir);
    let candidates: Vec<DirId> = self
      .unreadable_dirs
      .iter()
      .copied()
      .filter(|&id| {
        self
          .dirs
          .get(id)
          .is_some_and(|dw| dw.path == norm || dw.path.as_path().starts_with(norm.as_path()))
      })
      .collect();
    self.try_recover_unreadable_dirs(candidates);
  }

  /// Recovers direct unreadable children of `parent_dir` after a completed directory scan.
  pub(crate) fn recover_unreadable_children(&mut self, parent_dir: &InternedPath) {
    if self.unreadable_dirs.is_empty() {
      return;
    }
    let norm = normalize_dir_path(parent_dir);
    let Some(indexed) = self.unreadable_by_parent.get(&norm) else {
      return;
    };
    let candidates: Vec<DirId> = indexed
      .iter()
      .copied()
      .filter(|&id| self.dirs.get(id).is_some_and(|dw| !dw.scan.is_scanning()))
      .collect();
    self.try_recover_unreadable_dirs(candidates);
  }

  fn try_recover_unreadable_dirs(&mut self, candidates: Vec<DirId>) {
    for dir_id in candidates {
      let Some((path, has_os_watch, is_scanning)) = self.dirs.get(dir_id).map(|dw| {
        (
          dw.path.clone(),
          dw.os_watch.is_some(),
          dw.scan.is_scanning(),
        )
      }) else {
        continue;
      };
      let os_path = os_dir_path(&path);
      let (is_dir, _, _) = probe_directory(os_path.as_ref());
      if !is_dir || std::fs::read_dir(os_path.as_ref()).is_err() {
        continue;
      }
      if !has_os_watch {
        let os_id = self.event_source.acquire(dir_id, path);
        if let Some(dw) = self.dirs.get_mut(dir_id) {
          dw.os_watch = Some(os_id);
        }
      }
      if is_scanning {
        if let Some(dw) = self.dirs.get_mut(dir_id) {
          dw.scan.request_again(ScanMode::Incremental);
        }
      } else {
        self.schedule_scan(dir_id, ScanMode::Incremental);
      }
    }
  }

  pub(crate) fn recover_directory(&mut self, dir_id: DirId, mtime: u64) {
    let mut events = Vec::new();
    self.recover_directory_with_events(dir_id, mtime, &mut events);
    self.dispatch_queue.extend(events);
  }

  pub(crate) fn recover_directory_with_events(
    &mut self,
    dir_id: DirId,
    mtime: u64,
    events: &mut Vec<DirEvent>,
  ) {
    let Some((exists, path)) = self.dirs.get(dir_id).map(|dw| (dw.exists, dw.path.clone())) else {
      return;
    };
    if exists {
      return;
    }
    let os_path = os_dir_path(&path);
    let (is_dir, is_symlink, _) = probe_directory(os_path.as_ref());
    if !is_dir {
      return;
    }
    match std::fs::read_dir(os_path.as_ref()) {
      Ok(_) => {}
      Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
        if self.dirs.contains_key(dir_id) {
          self.set_dir_unreadable(dir_id, true);
        }
        events.push(DirEvent::DirChanged {
          dir: dir_id,
          item: path,
          safe_time: mtime.max(current_time()),
          initial: false,
          kind: ChangeKind::AddDir,
        });
        return;
      }
      Err(_) => return,
    }
    self.set_dir_unreadable(dir_id, false);
    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return;
    };
    dw.exists = true;
    dw.is_symlink_dir = is_symlink;
    dw.removal_reported = false;
    if dw.os_watch.is_none() {
      let os_id = self.event_source.acquire(dir_id, path.clone());
      dw.os_watch = Some(os_id);
    }
    self.maybe_release_parent_guard(dir_id);
    self.schedule_scan(dir_id, ScanMode::Incremental);
    events.push(DirEvent::DirChanged {
      dir: dir_id,
      item: path.clone(),
      safe_time: mtime.max(current_time()),
      initial: false,
      kind: ChangeKind::AddDir,
    });
    if self.follow_symlinks {
      self.mark_dirty_rebinds_under(&path);
    }
  }

  pub(crate) fn apply_effects(&mut self, effects: Vec<DirEffect>) {
    let mut close_stack = Vec::new();
    self.collect_effects_into_stack(effects, &mut close_stack);
    self.close_subs(close_stack);
  }

  pub(crate) fn collect_effects_into_stack(
    &mut self,
    effects: Vec<DirEffect>,
    close_stack: &mut Vec<SubId>,
  ) {
    for effect in effects {
      match effect {
        DirEffect::ScheduleScan { dir, mode } => self.schedule_scan(dir, mode),
        DirEffect::AttachNestedChild {
          parent,
          entry_path,
          target_dir,
          real_path,
          appeared,
        } => {
          self.attach_nested_child(parent, entry_path, target_dir, real_path, appeared);
        }
        DirEffect::UpdateSymlinkFileTarget {
          link_dir,
          link_path,
          next,
        } => {
          self.update_symlink_file_target(link_dir, link_path, next);
        }
        DirEffect::CloseSub(sub) => close_stack.push(sub),
        DirEffect::EnterAbsentState { dir, gone } => self.enter_absent_state(dir, gone),
        DirEffect::RecoverDirectory { dir, mtime } => self.recover_directory(dir, mtime),
        DirEffect::SweepMissingAncestors { start } => self.sweep_missing_ancestors(&start),
        // Symlink scopes land in Milestone 2 (PR 7).
        DirEffect::ReleaseSymlinkScopeTarget { .. } | DirEffect::ForgetWaitingSymlink { .. } => {}
      }
    }
  }

  pub(crate) fn sweep_missing_ancestors(&mut self, start: &InternedPath) {
    let mut top_missing = start.clone();
    for ancestor_path in start.as_path().ancestors().skip(1) {
      if ancestor_path.parent().is_none() {
        break;
      }
      let ancestor = normalize_dir_path(&InternedPath::from(ancestor_path));
      let ancestor_missing = match std::fs::metadata(os_dir_path(&ancestor).as_ref()) {
        Ok(meta) => !meta.is_dir(),
        Err(err) => is_path_missing_error(&err),
      };
      if !ancestor_missing {
        break;
      }
      top_missing = ancestor;
    }

    self.sweep_existing_subtree(&top_missing, true);
  }

  fn sweep_existing_subtree(&mut self, root: &InternedPath, gone: bool) -> bool {
    let mut targets: Vec<(usize, DirId)> = self
      .dirs
      .iter()
      .filter(|(_, dw)| {
        dw.has_live_directory()
          && (dw.path == *root || dw.path.as_path().starts_with(root.as_path()))
      })
      .map(|(id, dw)| (dw.path.as_str().len(), id))
      .collect();
    if targets.is_empty() {
      return false;
    }
    targets.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut close_stack = Vec::new();
    for (_, dir_id) in targets {
      let mut events = Vec::new();
      let mut effects = Vec::new();
      if let Some(dw) = self.dirs.get_mut(dir_id)
        && dw.has_live_directory()
      {
        dw.on_directory_removed(gone, &mut events, &mut effects);
      }
      self.dispatch_queue.extend(events);
      self.collect_effects_into_stack(effects, &mut close_stack);
    }
    while let Some(sub_id) = close_stack.pop() {
      self.close_sub(sub_id);
    }
    true
  }

  pub(crate) fn attach_nested_child(
    &mut self,
    parent: DirId,
    entry_path: InternedPath,
    target_dir: InternedPath,
    real_path: Option<InternedPath>,
    appeared: bool,
  ) {
    // Directory symlink following lands in Milestone 2 (PR 7).
    if real_path.is_some() {
      return;
    }
    let Some(parent_dw) = self.dirs.get(parent) else {
      return;
    };
    if !parent_dw.descends() || !parent_dw.directories.contains_key(&entry_path) {
      return;
    }
    let parent_depth = u32::try_from(parent_dw.watch_depth.saturating_sub(1)).unwrap_or(0);
    let child_attach_start = if appeared {
      1
    } else {
      parent_dw.min_dir_start_time(&self.subs).unwrap_or(1).max(1)
    };

    let target_norm = normalize_dir_path(&target_dir);
    if let Some(&existing_id) = self.dir_by_path.get(&target_norm)
      && self.dirs.get(existing_id).is_some_and(|d| !d.exists)
      && probe_directory(os_dir_path(&target_dir).as_ref()).0
    {
      self.recover_directory(existing_id, current_time());
    }

    let child_sub = self.watch_dir_with_chain(
      &target_dir,
      child_attach_start,
      parent_depth,
      SubConsumer::NestedChild {
        parent_dir: parent,
        entry_path: entry_path.clone(),
        appeared,
      },
      false,
      None,
    );

    if let Some(parent_dw) = self.dirs.get_mut(parent) {
      parent_dw.directories.insert(
        entry_path,
        ChildDirState::Nested {
          sub: child_sub,
          followed_real_path: None,
        },
      );
    }
  }

  #[inline(never)]
  fn update_symlink_file_target(
    &mut self,
    link_dir: DirId,
    link_path: InternedPath,
    next: Option<FileLink>,
  ) {
    let next_target = match next {
      None => None,
      Some(FileLink::Ignored(p)) => Some(FileLinkTarget::Ignored(p)),
      Some(FileLink::Resolved(real_path)) => {
        let already_same = self
          .dirs
          .get(link_dir)
          .and_then(|d| d.symlink_file_targets.get(&link_path))
          .is_some_and(|b| b.target.watched_path() == Some(&real_path));
        if already_same {
          if let Some(d) = self.dirs.get_mut(link_dir)
            && let Some(binding) = d.symlink_file_targets.get_mut(&link_path)
          {
            binding.target_missing = false;
          }
          return;
        }
        let Some(target_owner) = DirNode::owner_path(&real_path) else {
          return;
        };
        let target_start = self
          .dirs
          .get(link_dir)
          .filter(|d| d.scan.is_scanning() && !d.symlink_file_targets.contains_key(&link_path))
          .and_then(|d| d.min_dir_start_time(&self.subs))
          .filter(|&t| t > 1)
          .unwrap_or_else(current_time);
        let sub = self.watch_entry(
          &target_owner,
          real_path.clone(),
          target_start,
          SubConsumer::SymlinkFileTarget {
            link_dir,
            link_path: link_path.clone(),
          },
        );
        Some(FileLinkTarget::Watched { real_path, sub })
      }
    };

    let mut effects = Vec::new();
    if let Some(dw) = self.dirs.get_mut(link_dir) {
      dw.update_symlink_file_binding(&link_path, next_target, &mut effects);
    } else if let Some(FileLinkTarget::Watched { sub, .. }) = next_target {
      effects.push(DirEffect::CloseSub(sub));
    }
    self.apply_effects(effects);
  }
}
