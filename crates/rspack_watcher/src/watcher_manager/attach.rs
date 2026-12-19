use std::time::SystemTime;

use rspack_paths::{AssertUtf8, InternedPath};

use super::{DirAttachOutcome, FileAttachOutcome, NestedSubdirAttach, WatcherManager};
use crate::{
  EventBatch,
  directory_watcher::{DirectoryWatcher, WatcherSubKind},
  link_resolver::strip_windows_verbatim,
  paths::{LogicalPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
  scan::{ScanAncestry, ScanMode},
  time::{metadata_mtime, probe_directory},
};

fn push_canonical_dir(ancestry: &ScanAncestry, dir: &InternedPath) -> ScanAncestry {
  let os_path = os_dir_path(dir);
  match std::fs::canonicalize(&*os_path) {
    Ok(real) => ancestry.pushed(strip_windows_verbatim(real.assert_utf8())),
    Err(_) => ancestry.clone(),
  }
}

struct WarmDirAttach {
  needs_initial_scan: bool,
  needs_incremental_rescan: bool,
  events: EventBatch,
  nested_subdirs: Vec<InternedPath>,
}

impl WarmDirAttach {
  fn initial() -> Self {
    Self {
      needs_initial_scan: true,
      needs_incremental_rescan: false,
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
  let plan = dw.nested_attach_plan(turned_nested, follow_symlinks);
  WarmDirAttach {
    needs_initial_scan: false,
    needs_incremental_rescan: plan.rescan_self_incremental,
    events,
    nested_subdirs: plan.subdirs,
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
      needs_initial_scan: attach.needs_initial_scan,
      needs_incremental_rescan: attach.needs_incremental_rescan,
      events: attach.events,
      nested_subdirs: attach.nested_subdirs,
    }
  }

  pub(crate) fn attach_existing_nested_subdirs(
    &self,
    parent: &InternedPath,
    subdirs: Vec<InternedPath>,
    start_time: u64,
    parent_ancestry: ScanAncestry,
  ) -> NestedSubdirAttach {
    let mut initial_dirs_to_scan = Vec::new();
    let mut incremental_dirs_to_rescan = Vec::new();
    let mut events = Vec::new();
    let initial_ancestry = if self.follow_symlinks {
      push_canonical_dir(&parent_ancestry, parent)
    } else {
      ScanAncestry::empty()
    };
    let mut worklist = vec![(parent.clone(), subdirs, initial_ancestry)];

    while let Some((p, children, child_ancestry)) = worklist.pop() {
      for child_dir in children {
        let os_path = os_dir_path(&child_dir);
        let child_meta = if self.follow_symlinks {
          std::fs::metadata(&*os_path)
        } else {
          std::fs::symlink_metadata(&*os_path)
        };
        let Ok(child_meta) = child_meta.ok().filter(|meta| meta.is_dir()).ok_or(()) else {
          continue;
        };
        let child_mtime = (start_time > 1
          && self
            .directories
            .get(&child_dir)
            .is_some_and(|dw| !dw.scan().is_initial() && dw.exists_on_disk))
        .then(|| metadata_mtime(&child_meta))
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
        self.clear_swept_absent_ancestors(&child_dir);
        events.extend(attach.events);
        if attach.needs_initial_scan {
          initial_dirs_to_scan.push((child_dir, child_ancestry.clone()));
        } else {
          if attach.needs_incremental_rescan {
            incremental_dirs_to_rescan.push((child_dir.clone(), child_ancestry.clone()));
          }
          if !attach.nested_subdirs.is_empty() {
            let next_ancestry = if self.follow_symlinks {
              push_canonical_dir(&child_ancestry, &child_dir)
            } else {
              ScanAncestry::empty()
            };
            worklist.push((child_dir, attach.nested_subdirs, next_ancestry));
          }
        }
      }
    }

    NestedSubdirAttach {
      initial_dirs_to_scan,
      incremental_dirs_to_rescan,
      events,
    }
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
}
