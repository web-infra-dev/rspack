use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{DirAttachOutcome, FileAttachOutcome, WatcherManager};
use crate::{
  EventBatch,
  directory_watcher::{DirectoryWatcher, NestedAttachPlan, WatcherSubKind},
  paths::{LogicalPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
  scan::ScanMode,
  symlink_scope::{ClaimOutcome, extend_real_chain, is_same_or_ancestor},
  time::{disk_mtime, probe_directory},
};

pub(crate) struct FollowedSymlinkAttach {
  pub(crate) target_dir: InternedPath,
  pub(crate) needs_scan: bool,
  pub(crate) initial: bool,
  pub(crate) attach_events: EventBatch,
  pub(crate) nested_subdirs: Vec<InternedPath>,
}

struct WarmDirAttach {
  needs_scan: bool,
  events: EventBatch,
  nested_subdirs: Vec<InternedPath>,
}

impl WarmDirAttach {
  fn initial() -> Self {
    Self {
      needs_scan: true,
      events: Vec::new(),
      nested_subdirs: Vec::new(),
    }
  }
}

fn plan_warm_dir_attach(
  dw: &mut DirectoryWatcher,
  turned_nested: bool,
  follow_symlinks: bool,
  start_time: u64,
  parent_has_missing: bool,
  dir_mtime: Option<SystemTime>,
) -> WarmDirAttach {
  let events = dw.collect_directory_attach_events(start_time, parent_has_missing, dir_mtime);
  match dw.nested_attach_plan(turned_nested, follow_symlinks) {
    NestedAttachPlan::None => WarmDirAttach {
      needs_scan: false,
      events,
      nested_subdirs: Vec::new(),
    },
    NestedAttachPlan::RescanSelf => WarmDirAttach {
      needs_scan: true,
      events,
      nested_subdirs: Vec::new(),
    },
    NestedAttachPlan::AttachSubdirs(nested_subdirs) => WarmDirAttach {
      needs_scan: false,
      events,
      nested_subdirs,
    },
  }
}

impl WatcherManager {
  pub(crate) fn attach_file(
    &self,
    target: TargetRef<'_>,
    kind: WatcherSubKind,
    logical_path: &LogicalPath,
    start_time: u64,
  ) -> Option<FileAttachOutcome> {
    let target_path = target.as_interned();
    let dir = owner_path(target_path)?;
    self.clear_swept_absent_ancestors(&dir);
    let mut dw = self.watcher_mut(&dir);
    dw.entry_subscribers_mut()
      .add(target, kind, logical_path, start_time);
    if dw.scan().is_scanning() {
      let mode = ScanMode::from_initial(dw.scan().is_initial());
      dw.scan_mut().request_again(mode);
    }
    let needs_initial_scan = dw.scan().needs_initial_scan();
    let event_kind = dw.check_target_on_attach(target, kind, logical_path, start_time);
    Some(FileAttachOutcome {
      dir,
      needs_initial_scan,
      event_kind,
    })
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

    let attach = {
      let mut dw = self.watcher_mut(&norm);
      dw.dir_subscribers_mut().add(logical_dir, start_time);
      let turned_nested = dw.set_nested_watching(true);
      if dw.scan().is_initial() || is_dir {
        dw.mark_exists_on_disk(is_dir);
      }
      if dw.scan().is_initial() {
        WarmDirAttach::initial()
      } else {
        plan_warm_dir_attach(
          &mut dw,
          turned_nested,
          self.follow_symlinks,
          start_time,
          parent_has_missing,
          dir_mtime,
        )
      }
    };

    if is_dir {
      self.absent_dws.remove(&norm);
      self.clear_swept_absent_ancestors(&norm);
      if is_symlink {
        self.attach_symlink_parent_watch(&norm, false);
      }
    } else {
      self.absent_dws.insert(norm.clone());
    }

    DirAttachOutcome {
      norm,
      needs_initial_scan: attach.needs_scan,
      events: attach.events,
      nested_subdirs: attach.nested_subdirs,
    }
  }

  pub(crate) fn attach_existing_nested_subdirs(
    &self,
    parent: &InternedPath,
    subdirs: Vec<InternedPath>,
    start_time: u64,
  ) -> (Vec<InternedPath>, EventBatch) {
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
        self.propagate_scope_and_chain_to_real_child(&p, &child_dir);
        let attach = {
          let mut child = self.watcher_mut(&child_dir);
          let was_initial = child.scan().is_initial();
          let prev_exists = child.exists_on_disk;
          let turned_nested = child.attach_parent_context(p.clone());
          if was_initial || !prev_exists {
            WarmDirAttach::initial()
          } else {
            plan_warm_dir_attach(
              &mut child,
              turned_nested,
              self.follow_symlinks,
              start_time,
              false,
              child_mtime,
            )
          }
        };
        self.absent_dws.remove(&child_dir);
        self.clear_swept_absent_ancestors(&child_dir);
        events.extend(attach.events);
        if attach.needs_scan {
          dirs_to_scan.push(child_dir);
        } else if !attach.nested_subdirs.is_empty() {
          worklist.push((child_dir, attach.nested_subdirs));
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
    let Some(parent) = owner_path(norm) else {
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
    let Some(parent) = owner_path(&norm) else {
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
    self.propagate_scope_and_chain_to_real_child(&parent, &norm);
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
    self.clear_swept_absent_ancestors(&norm);
    added
  }

  #[inline(never)]
  pub(crate) fn propagate_scope_and_chain_to_real_child(
    &self,
    parent: &InternedPath,
    child: &InternedPath,
  ) {
    let Some((scope, real_chain)) = self
      .directories
      .get(parent)
      .map(|dw| (dw.scope(), dw.real_chain().cloned()))
    else {
      return;
    };
    if scope.is_none() && real_chain.is_none() {
      return;
    }
    let next_chain = real_chain
      .as_ref()
      .map(|base| extend_real_chain(parent, Some(base)));
    let mut child_dw = self.watcher_mut(child);
    if let Some(sid) = scope
      && child_dw.scope().is_none()
    {
      child_dw.set_scope(sid);
    }
    if !child_dw.has_explicit_directory_sub()
      && child_dw.real_chain().is_none()
      && let Some(chain) = next_chain
    {
      child_dw.set_real_chain(chain);
    }
  }

  #[inline(never)]
  pub(crate) fn attach_followed_dir_symlink(
    &self,
    parent: &InternedPath,
    entry_path: &InternedPath,
    real_path: &InternedPath,
    child_mtime: Option<SystemTime>,
    min_dir_start_time: Option<u64>,
    scan_id: Option<u64>,
  ) -> Option<FollowedSymlinkAttach> {
    if self.is_closed() {
      return None;
    }
    let parent_chain = self.directories.get(parent).and_then(|dw| {
      if !dw.nested_watching || !dw.directories.contains(entry_path) {
        return None;
      }
      if let Some(id) = scan_id
        && !dw.scan().matches_id(id)
      {
        return None;
      }
      Some(dw.real_chain().cloned())
    })?;

    let with_parent = extend_real_chain(parent, parent_chain.as_ref());
    if with_parent
      .iter()
      .any(|ancestor| is_same_or_ancestor(real_path, ancestor))
    {
      return None;
    }

    let scope_id = self.ensure_scope(parent);
    if matches!(
      self
        .symlink_scopes
        .claim_target(scope_id, parent, entry_path, real_path),
      ClaimOutcome::Waiting
    ) {
      return None;
    }

    let recorded = self.directories.get_mut(parent).is_some_and(|mut dw| {
      let valid = dw.nested_watching
        && dw.directories.contains(entry_path)
        && scan_id.is_none_or(|id| dw.scan().matches_id(id));
      if !valid {
        return false;
      }
      let prev = dw.set_followed_dir_symlink(entry_path.clone(), real_path.clone());
      if prev.is_none() {
        self.inc_dir_symlink_edges();
      }
      true
    });
    if !recorded {
      self
        .symlink_scopes
        .release_target(scope_id, real_path, parent, entry_path);
      return None;
    }

    let effective_start_time = min_dir_start_time
      .or_else(|| self.min_ancestor_dir_start_time(parent))
      .unwrap_or(0);
    let mtime = child_mtime.or_else(|| {
      (effective_start_time > 1
        && self
          .directories
          .get(real_path)
          .is_some_and(|dw| !dw.scan().is_initial() && dw.exists_on_disk))
      .then(|| disk_mtime(real_path))
      .flatten()
    });

    let (was_initial, attach) = {
      let mut child = self.watcher_mut(real_path);
      if !child.has_explicit_directory_sub() {
        if child.scope().is_none() {
          child.set_scope(scope_id);
        }
        if child.real_chain().is_none() {
          child.set_real_chain(with_parent);
        }
      }
      let was_initial = child.scan().is_initial();
      let prev_exists = child.exists_on_disk;
      let turned_nested = child.attach_symlink_parent(parent.clone());
      let attach = if was_initial || !prev_exists {
        WarmDirAttach::initial()
      } else {
        plan_warm_dir_attach(
          &mut child,
          turned_nested,
          self.follow_symlinks,
          effective_start_time,
          false,
          mtime,
        )
      };
      (was_initial, attach)
    };

    self.absent_dws.remove(real_path);
    self.clear_swept_absent_ancestors(real_path);

    Some(FollowedSymlinkAttach {
      target_dir: real_path.clone(),
      needs_scan: attach.needs_scan,
      initial: was_initial,
      attach_events: attach.events,
      nested_subdirs: attach.nested_subdirs,
    })
  }
}
