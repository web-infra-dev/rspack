use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{DirAttachOutcome, FileAttachOutcome, WatcherManager, normalize_dir_path, os_dir_path};
use crate::{
  FsEventKind,
  directory_watcher::{
    DirectoryWatcher, NestedAttachPlan, ParentWatchKind, ScanMode, WatcherSubKind,
  },
  paths::{LogicalPath, TargetRef},
  time::{disk_mtime, probe_directory},
};

struct WarmDirAttach {
  needs_scan: bool,
  events: Vec<(InternedPath, FsEventKind)>,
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
      self.dangling_symlink_dws.remove(&norm);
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
        dw.set_parent_watch(ParentWatchKind::Symlink);
        true
      });
    if !attached && require_explicit {
      let _ = self.detach_parent_watch(norm);
    }
    attached
  }

  /// Marks `norm` as absent on disk and registers it in its parent DW's
  /// `parent_watch_targets` (creating the parent DW if necessary). Returns the
  /// normalized parent path when delegation succeeded.
  pub(crate) fn attach_absent_parent_watch(&self, norm: &InternedPath) -> Option<InternedPath> {
    if self.is_closed() {
      return None;
    }
    let parent = DirectoryWatcher::owner(norm)?;
    let marked = self.directories.get_mut(norm).is_some_and(|mut dw| {
      dw.mark_exists_on_disk(false);
      dw.set_parent_watch(ParentWatchKind::Absent);
      true
    });
    if !marked {
      return None;
    }
    self
      .watcher_mut(&parent)
      .add_parent_watch_target(norm.clone());
    if self.is_closed() || !self.directories.contains_key(norm) {
      let _ = self.detach_parent_watch(norm);
      return None;
    }
    if os_dir_path(norm).is_symlink() {
      self.dangling_symlink_dws.insert(norm.clone());
    } else {
      self.dangling_symlink_dws.remove(norm);
    }
    Some(parent)
  }

  /// Delegates an absent directory up through its parent DWs until reaching an
  /// existing ancestor DW (the carrier) or the filesystem root. Returns the
  /// existing carrier directory when one was reached.
  pub(crate) fn delegate_absent_chain(&self, dir: &InternedPath) -> Option<InternedPath> {
    let mut current = normalize_dir_path(dir);
    loop {
      let exists = self.directories.get(&current).map(|dw| dw.exists_on_disk)?;
      if exists {
        return Some(current);
      }
      let parent = self.attach_absent_parent_watch(&current)?;
      current = parent;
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
    let detached_absent = {
      let mut child = self.watcher_mut(&norm);
      child.attach_parent_context(parent.clone());
      child.clear_absent_parent_watch()
    };
    if detached_absent {
      self.dangling_symlink_dws.remove(&norm);
      let _ = self.detach_parent_watch(&norm);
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
}
