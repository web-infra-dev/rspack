use std::time::SystemTime;

use rspack_paths::{InternedPath, InternedPathMap};

use super::{DirAttachOutcome, FileAttachOutcome, WatcherManager};
use crate::{
  EventBatch,
  graph::{DirGraph, DirNode, ExternalEntryKind, NestedAttachPlan, SubConsumer, SubId},
  paths::{LogicalPath, TargetRef, normalize_dir_path, os_dir_path, owner_path},
  scan::ScanMode,
  time::{disk_mtime, probe_directory},
};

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
  dw: &mut DirNode,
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
    kind: ExternalEntryKind,
    logical_path: &LogicalPath,
    start_time: u64,
  ) -> Option<FileAttachOutcome> {
    let target_path = target.as_interned();
    let dir = owner_path(target_path)?;
    let mut graph = self.lock_graph();
    graph.clear_swept_absent_ancestors(&dir);
    let (dir_id, sub_id) = graph.add_entry_sub(
      &dir,
      target_path.clone(),
      start_time,
      SubConsumer::ExternalEntry {
        kind,
        logical: logical_path.clone(),
      },
    );
    let DirGraph { dirs, subs, .. } = &mut *graph;
    let dw = &mut dirs[dir_id];
    if dw.scan().is_scanning() {
      let mode = ScanMode::from_initial(dw.scan().is_initial());
      dw.scan_mut().request_again(mode);
    }
    let needs_initial_scan = dw.scan().needs_initial_scan();
    let event_kind = dw.check_target_on_attach(subs, target_path, kind, logical_path, start_time);
    Some(FileAttachOutcome {
      dir,
      sub_id,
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
    let mut graph = self.lock_graph();
    let parent_has_missing =
      graph.parent_has_missing_sub_for_logical(norm_target.as_ref(), logical_dir);
    let norm = norm_target.into_interned();
    let (dir_id, sub_id, turned_nested) = graph.add_dir_sub(
      &norm,
      start_time,
      u32::MAX,
      SubConsumer::ExternalDir {
        logical: logical_dir.clone(),
      },
      Some((is_dir, is_symlink)),
    );
    let attach = {
      let dw = &mut graph.dirs[dir_id];
      if dw.scan().is_initial() || is_dir {
        dw.mark_exists_on_disk(is_dir);
      }
      if is_dir {
        dw.is_symlink_dir = is_symlink;
      }
      if dw.scan().is_initial() {
        WarmDirAttach::initial()
      } else {
        plan_warm_dir_attach(
          dw,
          turned_nested,
          self.follow_symlinks,
          start_time,
          parent_has_missing,
          dir_mtime,
        )
      }
    };

    if is_dir {
      graph.absent_dirs.remove(&dir_id);
      graph.clear_swept_absent_ancestors(&norm);
      if is_symlink && !self.follow_symlinks {
        graph.attach_parent_guard(dir_id, false);
      } else {
        let mut closed = Vec::new();
        graph.maybe_release_parent_guard(dir_id, &mut closed);
        graph.close_subs(closed);
      }
    } else {
      graph.absent_dirs.insert(dir_id);
      graph.attach_parent_guard(dir_id, true);
    }

    DirAttachOutcome {
      norm,
      sub_id,
      needs_initial_scan: attach.needs_scan,
      events: attach.events,
      nested_subdirs: attach.nested_subdirs,
    }
  }

  pub(crate) fn attach_missing_dir(
    &self,
    target_dir: TargetRef<'_>,
    logical_dir: &LogicalPath,
    start_time: u64,
  ) -> SubId {
    let norm = normalize_dir_path(target_dir.as_interned());
    let mut graph = self.lock_graph();
    let (_, sub_id, _) = graph.add_dir_sub(
      &norm,
      start_time,
      0,
      SubConsumer::MissingDir {
        logical: logical_dir.clone(),
      },
      Some((true, false)),
    );
    sub_id
  }

  pub(crate) fn attach_existing_nested_subdirs(
    &self,
    parent: &InternedPath,
    subdirs: Vec<InternedPath>,
    start_time: u64,
  ) -> (Vec<InternedPath>, EventBatch) {
    let mut mtime_cache: InternedPathMap<Option<SystemTime>> = InternedPathMap::default();
    if start_time > 1 {
      let mut probe_list = Vec::new();
      {
        let graph = self.lock_graph();
        let mut stack = subdirs.clone();
        while let Some(dir) = stack.pop() {
          if let Some(dw) = graph.get_dir(&dir)
            && !dw.scan().is_initial()
            && dw.exists_on_disk
          {
            probe_list.push(dir);
            if !self.follow_symlinks {
              stack.extend(dw.nested_child_dirs());
            }
          }
        }
      }
      for dir in probe_list {
        mtime_cache.insert(dir.clone(), disk_mtime(&dir));
      }
    }

    let mut graph = self.lock_graph();
    let Some(root_parent_id) = graph.get_dir_id(parent) else {
      return (Vec::new(), Vec::new());
    };
    let mut dirs_to_scan = Vec::new();
    let mut events = Vec::new();
    let mut worklist = vec![(root_parent_id, subdirs)];

    while let Some((parent_id, children)) = worklist.pop() {
      for child_dir in children {
        let Some((child_id, was_initial, prev_exists, turned_nested)) =
          graph.attach_nested_child(parent_id, &child_dir, start_time)
        else {
          continue;
        };
        let child_mtime = mtime_cache.get(&child_dir).copied().flatten();
        let attach = if was_initial || !prev_exists {
          WarmDirAttach::initial()
        } else {
          plan_warm_dir_attach(
            &mut graph.dirs[child_id],
            turned_nested,
            self.follow_symlinks,
            start_time,
            false,
            child_mtime,
          )
        };
        events.extend(attach.events);
        if attach.needs_scan {
          dirs_to_scan.push(child_dir);
        } else if !attach.nested_subdirs.is_empty() {
          worklist.push((child_id, attach.nested_subdirs));
        }
      }
    }

    (dirs_to_scan, events)
  }

  #[cfg(feature = "testing")]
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
    let mut graph = self.lock_graph();
    let Some(parent_id) = graph.get_dir_id(&parent) else {
      return false;
    };
    let has_entry_sub = {
      let DirGraph { dirs, subs, .. } = &mut *graph;
      let parent_dw = &mut dirs[parent_id];
      if !parent_dw.nested_watching {
        return false;
      }
      parent_dw.has_entry_sub(subs, &norm)
    };
    let added =
      graph.dirs[parent_id].set_directory(&norm, birthtime, mtime, initial, has_entry_sub);
    graph.dirs[parent_id].scan_mut().record_live_update(&norm);
    graph.attach_nested_child(parent_id, &norm, 0);
    added
  }
}
