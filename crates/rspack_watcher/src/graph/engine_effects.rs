use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  engine::WatcherEngine,
  messages::EngineMsg,
  types::{ChangeKind, DirEffect, DirEvent, DirId, FileLink, SubConsumer, SubId, SubTarget},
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
    // Keep the parent alive while it still has in-flight stat work for this child
    // (for example an `explicit_remove` stat racing ahead of `DirSelfRemoved`).
    if let Some(sub) = self.subs.get(guard_sub)
      && let SubTarget::Entry(ref guarded_entry) = sub.target
      && let Some(parent_dw) = self.dirs.get(sub.dir)
      && (parent_dw.active_stats.contains_key(guarded_entry)
        || parent_dw
          .active_stats
          .keys()
          .any(|k| normalize_dir_path(k) == *guarded_entry))
    {
      return;
    }
    if let Some(dw) = self.dirs.get_mut(child_id) {
      dw.parent_guard = None;
    }
    self.close_sub(guard_sub);
  }

  pub(crate) fn sync_parent_guard(&mut self, dir_id: DirId) {
    let Some((exists, is_symlink_dir, has_guard)) = self
      .dirs
      .get(dir_id)
      .map(|dw| (dw.exists, dw.is_symlink_dir, dw.parent_guard.is_some()))
    else {
      return;
    };
    if is_symlink_dir && !self.follow_symlinks {
      if !has_guard {
        self.attach_parent_guard(dir_id, !exists);
      }
    } else {
      self.maybe_release_parent_guard(dir_id);
    }
  }

  pub(crate) fn spawn_check_parent_directory(&self, child_id: DirId) {
    let Some(child) = self.dirs.get(child_id) else {
      return;
    };
    let Some(guard_sub) = child.parent_guard else {
      return;
    };
    let Some(parent_id) = self.subs.get(guard_sub).map(|s| s.dir) else {
      return;
    };
    let Some(parent) = self.dirs.get(parent_id) else {
      return;
    };
    if parent.scan.is_initial()
      || (!parent.directories.contains_key(&child.path) && !parent.files.contains_key(&child.path))
    {
      return;
    }
    let child_path = child.path.clone();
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
      let (is_dir, is_symlink_dir, _) = probe_directory(os_path.as_ref());
      if !is_dir || std::fs::read_dir(os_path.as_ref()).is_err() {
        continue;
      }
      if let Some(dw) = self.dirs.get_mut(dir_id) {
        dw.is_symlink_dir = is_symlink_dir;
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
        if let Some(dw) = self.dirs.get_mut(dir_id) {
          dw.is_symlink_dir = is_symlink;
        }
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
    self.sync_parent_guard(dir_id);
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

  pub(crate) fn sweep_existing_subtree(&mut self, root: &InternedPath, gone: bool) {
    let mut targets: Vec<(usize, DirId)> = self
      .dirs
      .iter()
      .filter(|(_, dw)| {
        dw.exists && (dw.path == *root || dw.path.as_path().starts_with(root.as_path()))
      })
      .map(|(id, dw)| (dw.path.as_str().len(), id))
      .collect();
    targets.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut close_stack = Vec::new();
    for (_, dir_id) in targets {
      let mut events = Vec::new();
      let mut effects = Vec::new();
      if let Some(dw) = self.dirs.get_mut(dir_id)
        && dw.exists
      {
        dw.on_directory_removed(gone, &mut events, &mut effects);
      }
      self.dispatch_queue.extend(events);
      self.collect_effects_into_stack(effects, &mut close_stack);
    }
    while let Some(sub_id) = close_stack.pop() {
      self.close_sub(sub_id);
    }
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

  fn refresh_single_replaced_dir(&mut self, dir_id: DirId, is_symlink_dir: bool) {
    let follow_symlinks = self.follow_symlinks;
    let mut events = Vec::new();
    let mut effects = Vec::new();
    let Some(dir_path) = self.dirs.get(dir_id).map(|dw| dw.path.clone()) else {
      return;
    };
    let old_os_id = self.dirs.get_mut(dir_id).and_then(|dw| dw.os_watch.take());
    if let Some(old_os_id) = old_os_id {
      self.event_source.release(old_os_id);
    }
    self.event_source.invalidate_watch_path(&dir_path);
    let new_os_id = self.event_source.acquire(dir_id, dir_path.clone());
    if let Some(dw) = self.dirs.get_mut(dir_id) {
      dw.is_symlink_dir = is_symlink_dir;
      dw.os_watch = Some(new_os_id);
      for rec in dw.files.values_mut() {
        rec.reported = crate::time::ReportedBaseline::Unknown;
      }
      dw.replaced_on_disk = true;
      dw.detach_replaced_subdirs(follow_symlinks, &mut events, &mut effects);
    } else {
      self.event_source.release(new_os_id);
      return;
    }
    self.dispatch_queue.extend(events);
    self.apply_effects(effects);
    self.sync_parent_guard(dir_id);
    if follow_symlinks {
      self.mark_dirty_rebinds_under(&dir_path);
    }
    self.schedule_scan(dir_id, ScanMode::Incremental);
  }

  pub(crate) fn refresh_replaced_dir_subtree(&mut self, root_id: DirId, root_is_symlink: bool) {
    let Some(root_path) = self.dirs.get(root_id).map(|dw| dw.path.clone()) else {
      return;
    };
    self.refresh_single_replaced_dir(root_id, root_is_symlink);

    let mut descendants: Vec<(usize, DirId)> = self
      .dirs
      .iter()
      .filter(|&(id, dw)| {
        id != root_id && dw.path != root_path && dw.path.as_path().starts_with(root_path.as_path())
      })
      .map(|(id, dw)| (dw.path.as_str().len(), id))
      .collect();
    descendants.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, desc_id) in descendants {
      let Some((desc_path, desc_exists)) = self
        .dirs
        .get(desc_id)
        .map(|dw| (dw.path.clone(), dw.exists))
      else {
        continue;
      };
      let (is_dir, is_symlink_dir, _) = probe_directory(os_dir_path(&desc_path).as_ref());
      if !is_dir {
        if desc_exists {
          let mut events = Vec::new();
          let mut effects = Vec::new();
          if let Some(dw) = self.dirs.get_mut(desc_id) {
            dw.on_directory_removed(true, &mut events, &mut effects);
          }
          self.dispatch_queue.extend(events);
          self.apply_effects(effects);
        }
      } else if desc_exists {
        self.refresh_single_replaced_dir(desc_id, is_symlink_dir);
      } else {
        self.recover_directory(desc_id, current_time());
      }
    }
  }
}
