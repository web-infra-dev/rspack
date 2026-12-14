use std::time::SystemTime;

use rspack_paths::InternedPath;

use super::{
  DirAttachOutcome, FileAttachOutcome, WatcherManager, nearest_existing_dir, normalize_dir_path,
  os_dir_path,
};
use crate::{
  FsEventKind, SymlinkWatchTarget,
  directory_watcher::{DirectoryWatcher, ScanMode, WatcherSubKind},
  paths::{LogicalPath, TargetRef},
  router::{OutgoingSymlinkTarget, SmallVisited},
  time::{disk_mtime, probe_directory},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymlinkParentWatchMode {
  Always,
  RequireExplicit,
}

pub(crate) struct DirSymlinkAttach {
  pub(crate) target_norm: InternedPath,
  pub(crate) was_initial: bool,
  pub(crate) prev_exists: bool,
  pub(crate) rescan_self: bool,
  pub(crate) attach_events: Vec<(InternedPath, FsEventKind)>,
  pub(crate) nested_subdirs: Vec<InternedPath>,
}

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
  let plan = dw.nested_attach_plan(turned_nested, follow_symlinks);
  WarmDirAttach {
    needs_scan: plan.rescan_self,
    events,
    nested_subdirs: plan.attach_subdirs,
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
    dw.routes_mut()
      .entry_subscribers_mut()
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
      dw.routes_mut()
        .dir_subscribers_mut()
        .add(logical_dir, start_time);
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
      if is_symlink {
        self.attach_symlink_parent_watch(&norm, SymlinkParentWatchMode::Always);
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
          dirs_to_scan.push(child_dir.clone());
        }
        if !attach.nested_subdirs.is_empty() {
          worklist.push((child_dir, attach.nested_subdirs));
        }
      }
    }

    (dirs_to_scan, events)
  }

  pub(crate) fn attach_symlink_parent_watch(
    &self,
    norm: &InternedPath,
    mode: SymlinkParentWatchMode,
  ) -> bool {
    let Some(parent) = DirectoryWatcher::owner(norm) else {
      return true;
    };
    self
      .watcher_mut(&parent)
      .add_parent_watch_target(norm.clone());
    let attached = !self.is_closed()
      && self.directories.get_mut(norm).is_some_and(|mut dw| {
        if mode == SymlinkParentWatchMode::RequireExplicit && !dw.has_explicit_directory_sub() {
          return false;
        }
        dw.mark_watching_parent();
        true
      });
    if !attached {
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
        .is_some_and(|dw| dw.nested_watching && dw.has_subdir(&norm));
    if !parent_still_valid {
      self.cascade_detach_dir_forwards(vec![(parent, norm)]);
      return false;
    }
    self.absent_dws.remove(&norm);
    added
  }

  #[cfg(feature = "testing")]
  pub(crate) fn attach_forward_directory(
    &self,
    parent: &InternedPath,
    target: &InternedPath,
  ) -> bool {
    let parent_norm = normalize_dir_path(parent);
    let target_norm = normalize_dir_path(target);
    let is_non_lexical = DirectoryWatcher::owner(&target_norm).as_ref() != Some(&parent_norm);
    if is_non_lexical {
      self
        .watcher_mut(&parent_norm)
        .routes_mut()
        .set_outgoing_symlink(
          target_norm.clone(),
          OutgoingSymlinkTarget::Dir(target_norm.clone()),
        );
    }
    let turned_nested = self
      .watcher_mut(&target_norm)
      .attach_parent_context(parent_norm);
    self.absent_dws.remove(&target_norm);
    turned_nested
  }

  /// Returns `true` if attaching `owner_dir -> target_dir` would form a cycle
  /// with any active ancestor context reached via `forward_parents` or lexical
  /// parent directories.
  #[inline(never)]
  pub(crate) fn is_symlink_target_cycle(
    &self,
    owner_dir: &InternedPath,
    target_dir: &InternedPath,
  ) -> bool {
    let target_norm = normalize_dir_path(target_dir);
    let mut stack = vec![normalize_dir_path(owner_dir)];
    let mut visited = SmallVisited::default();

    while let Some(dir) = stack.pop() {
      if !visited.insert(dir.clone()) {
        continue;
      }
      if dir.starts_with(&target_norm) {
        return true;
      }
      if let Some(dw) = self.directories.get(&dir) {
        if dw.has_explicit_directory_sub()
          && let Ok(real_utf8) = crate::scan::canonicalize_utf8(os_dir_path(&dir).as_ref())
          && real_utf8.starts_with(target_norm.as_str())
        {
          return true;
        }
        dw.routes().for_each_forward_parent(|parent| {
          if !visited.contains(parent) {
            stack.push(parent.clone());
          }
        });
      }
      if let Some(parent) = DirectoryWatcher::owner(&dir)
        && !visited.contains(&parent)
      {
        stack.push(parent);
      }
    }

    false
  }

  /// Wires a physical directory-symlink `Forward` edge from `parent_dir`
  /// (which holds `link_path -> target_dir`) to the unique physical
  /// `DirectoryWatcher` at `target_dir`, promoting `target_dir` into active
  /// `nested_watching` without creating a logical slot at `link_path`.
  #[inline(never)]
  pub(crate) fn attach_dir_symlink_forward(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target_dir: &InternedPath,
    target_mtime: Option<SystemTime>,
    min_dir_start_time: Option<u64>,
  ) -> Option<DirSymlinkAttach> {
    if self.is_closed() {
      return None;
    }
    let parent_norm = normalize_dir_path(parent_dir);
    let target_norm = normalize_dir_path(target_dir);
    if parent_norm == target_norm
      || DirectoryWatcher::owner(&target_norm).as_ref() == Some(&parent_norm)
    {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }
    if self.is_symlink_target_cycle(&parent_norm, &target_norm) {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    let outgoing_target = OutgoingSymlinkTarget::Dir(target_norm.clone());
    let stale_target = {
      let mut parent_dw = self.directories.get_mut(&parent_norm)?;
      if !parent_dw.nested_watching {
        return None;
      }
      parent_dw
        .routes_mut()
        .set_outgoing_symlink(link_path.clone(), outgoing_target.clone())
    };
    if let Some(old_target) = stale_target {
      self.detach_outgoing_symlink_target(parent_norm.clone(), old_target);
    }
    if self.is_closed() {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    let (prev_exists, was_initial, warm) = {
      let mut target_dw = self.watcher_mut(&target_norm);
      let prev_exists = target_dw.exists_on_disk;
      let was_initial = target_dw.scan().is_initial();
      let turned_nested = target_dw.attach_parent_context(parent_norm.clone());
      let warm = if !was_initial && prev_exists {
        let mut plan = plan_warm_dir_attach(
          &mut target_dw,
          turned_nested,
          self.follow_symlinks,
          min_dir_start_time.unwrap_or(0),
          false,
          target_mtime,
        );
        if min_dir_start_time.is_none() {
          plan.events.clear();
        }
        plan
      } else {
        WarmDirAttach {
          needs_scan: false,
          events: Vec::new(),
          nested_subdirs: Vec::new(),
        }
      };
      (prev_exists, was_initial, warm)
    };

    // Deterministic tie-breaker if two concurrent scan waves closed a mutual
    // symlink cycle simultaneously: the lexicographically larger parent yields.
    if parent_norm.as_str() > target_norm.as_str()
      && self.is_symlink_target_cycle(&parent_norm, &target_norm)
    {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    let (still_valid, still_linked) = if self.is_closed() {
      (false, false)
    } else {
      self
        .directories
        .get(&parent_norm)
        .map_or((false, false), |dw| {
          if !dw.nested_watching {
            (false, false)
          } else {
            (
              dw.routes().has_outgoing_symlink(&link_path),
              dw.routes().has_outgoing_symlink_to(&outgoing_target),
            )
          }
        })
    };
    if !still_valid {
      if self.is_closed() {
        self.detach_symlink_forward(&parent_norm, &link_path);
      }
      if !still_linked {
        self.cascade_detach_dir_forwards(vec![(parent_norm, target_norm)]);
      }
      return None;
    }

    self.absent_dws.remove(&target_norm);
    Some(DirSymlinkAttach {
      target_norm,
      was_initial,
      prev_exists,
      rescan_self: warm.needs_scan,
      attach_events: warm.events,
      nested_subdirs: warm.nested_subdirs,
    })
  }

  /// Wires a file-level `Forward` edge from a canonical external file
  /// `target_file` back to `parent_dir` (which holds `link_path -> target_file`).
  /// Returns `Some(target_owner_dir)` when an external OS watch should be armed.
  #[inline(never)]
  pub(crate) fn attach_file_symlink_forward(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target_file: InternedPath,
    target_mtime: Option<SystemTime>,
  ) -> Option<InternedPath> {
    if self.is_closed() {
      return None;
    }
    let target_owner = DirectoryWatcher::owner(&target_file)?;
    let parent_norm = normalize_dir_path(parent_dir);
    if target_owner == parent_norm {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    let outgoing_target = OutgoingSymlinkTarget::File(target_file.clone());
    let stale_target = {
      let mut parent_dw = self.directories.get_mut(&parent_norm)?;
      if !parent_dw.nested_watching {
        return None;
      }
      parent_dw
        .routes_mut()
        .set_outgoing_symlink(link_path.clone(), outgoing_target.clone())
    };
    if let Some(old_target) = stale_target {
      self.detach_outgoing_symlink_target(parent_norm.clone(), old_target);
    }
    if self.is_closed() {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    {
      let mut target_dw = self.watcher_mut(&target_owner);
      target_dw
        .routes_mut()
        .add_entry_forward(target_file.clone(), parent_norm.clone());
      if let Some(mtime) = target_mtime
        && !target_dw.files.contains_key(&target_file)
      {
        target_dw.set_file_time(&target_file, mtime, true, true);
      }
    }

    let (still_valid, still_linked) = if self.is_closed() {
      (false, false)
    } else {
      self
        .directories
        .get(&parent_norm)
        .map_or((false, false), |dw| {
          if !dw.nested_watching {
            (false, false)
          } else {
            (
              dw.routes().has_outgoing_symlink(&link_path),
              dw.routes().has_outgoing_symlink_to(&outgoing_target),
            )
          }
        })
    };
    if !still_valid {
      if self.is_closed() {
        self.detach_symlink_forward(&parent_norm, &link_path);
      }
      if !still_linked {
        self.detach_file_symlink_forwards_batch(vec![(parent_norm, target_file)]);
      }
      return None;
    }
    Some(target_owner)
  }

  /// Checks `ignored`, attaches (or detaches if ignored) a context-discovered
  /// directory symlink, and returns the external OS watch target.
  pub(crate) async fn attach_context_dir_symlink(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target_dir: &InternedPath,
    target_mtime: Option<SystemTime>,
    min_dir_start_time: Option<u64>,
  ) -> Option<(DirSymlinkAttach, SymlinkWatchTarget)> {
    if !self.has_no_ignored() && self.is_ignored_path(target_dir.as_ref()).await {
      self.detach_symlink_forward(parent_dir, &link_path);
      return None;
    }
    let attach = self.attach_dir_symlink_forward(
      parent_dir,
      link_path,
      target_dir,
      target_mtime,
      min_dir_start_time,
    )?;
    let watch_target = SymlinkWatchTarget::Directory(attach.target_norm.clone());
    Some((attach, watch_target))
  }

  /// Checks `ignored`, attaches (or detaches if ignored) a context-discovered
  /// file symlink, and returns the external OS watch target for its owner dir.
  pub(crate) async fn attach_context_file_symlink(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target_file: InternedPath,
    target_mtime: Option<SystemTime>,
  ) -> Option<SymlinkWatchTarget> {
    if !self.has_no_ignored() && self.is_ignored_path(target_file.as_ref()).await {
      self.detach_symlink_forward(parent_dir, &link_path);
      return None;
    }
    let target_owner =
      self.attach_file_symlink_forward(parent_dir, link_path, target_file, target_mtime)?;
    Some(SymlinkWatchTarget::FileOwner(target_owner))
  }

  /// Registers a dangling external symlink inside `parent_dir` so recovery can
  /// re-resolve and attach it once `target` (or a missing ancestor) appears.
  pub(crate) fn attach_dangling_symlink_forward(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target: InternedPath,
  ) -> Option<SymlinkWatchTarget> {
    if self.is_closed() {
      return None;
    }
    let parent_norm = normalize_dir_path(parent_dir);
    let target_norm = normalize_dir_path(&target);
    let outgoing_target = OutgoingSymlinkTarget::Dangling(target_norm.clone());
    let stale_target = {
      let mut parent_dw = self.directories.get_mut(&parent_norm)?;
      if !parent_dw.nested_watching {
        return None;
      }
      parent_dw
        .routes_mut()
        .set_outgoing_symlink(link_path.clone(), outgoing_target.clone())
    };
    if let Some(old_target) = stale_target {
      self.detach_outgoing_symlink_target(parent_norm.clone(), old_target);
    }
    if self.is_closed() {
      self.detach_symlink_forward(&parent_norm, &link_path);
      return None;
    }

    self
      .dangling_symlinks
      .entry(target_norm.clone())
      .or_default()
      .insert(parent_norm.clone());

    let (still_valid, still_linked) = if self.is_closed() {
      (false, false)
    } else {
      self
        .directories
        .get(&parent_norm)
        .map_or((false, false), |dw| {
          if !dw.nested_watching {
            (false, false)
          } else {
            (
              dw.routes().has_outgoing_symlink(&link_path),
              dw.routes().has_outgoing_symlink_to(&outgoing_target),
            )
          }
        })
    };
    if !still_valid {
      if self.is_closed() {
        self.detach_symlink_forward(&parent_norm, &link_path);
      }
      if !still_linked {
        self.detach_dangling_symlink_forwards_batch(vec![(parent_norm, target_norm)]);
      }
      return None;
    }
    nearest_existing_dir(&target_norm).map(SymlinkWatchTarget::DanglingAncestor)
  }

  /// Checks `ignored`, registers (or detaches if ignored) a dangling context
  /// symlink, and returns the OS watch target for its nearest existing ancestor.
  pub(crate) async fn attach_context_dangling_symlink(
    &self,
    parent_dir: &InternedPath,
    link_path: InternedPath,
    target: InternedPath,
  ) -> Option<SymlinkWatchTarget> {
    if !self.has_no_ignored() && self.is_ignored_path(target.as_ref()).await {
      self.detach_symlink_forward(parent_dir, &link_path);
      return None;
    }
    self.attach_dangling_symlink_forward(parent_dir, link_path, target)
  }
}
