use std::time::SystemTime;

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  engine::WatcherEngine,
  types::{ChangeKind, DirEvent, DirId, SubId},
};
use crate::{
  paths::normalize_dir_path,
  scan::ScanMode,
  time::{
    FileRecord, ReportedBaseline, fs_accuracy, mtime_accuracy, mtime_safe_time, mtime_to_millis,
  },
};

/// Outcome of synchronizing a child directory entry against `DirNode`'s snapshot.
///
/// Scans only emit directory entry changes on existence or symlink-target transitions
/// (`Appeared` / `Retargeted`); already-known directories return `Existing` without emitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubdirSync {
  Appeared,
  Retargeted,
  Existing,
  Skipped,
}

impl SubdirSync {
  pub(crate) fn has_transition(self) -> bool {
    matches!(self, Self::Appeared | Self::Retargeted)
  }
}

pub(crate) struct FileTimeUpdate {
  pub(crate) initial: bool,
  pub(crate) ignore_when_equal: bool,
  pub(crate) check_aged_same_mtime: bool,
  pub(crate) appeared: bool,
  pub(crate) is_symlink: bool,
  pub(crate) now: u64,
}

impl WatcherEngine {
  pub(crate) fn set_file_time(
    &mut self,
    dir_id: DirId,
    entry: &InternedPath,
    mtime: SystemTime,
    opts: FileTimeUpdate,
    events: &mut Vec<DirEvent>,
  ) -> bool {
    let FileTimeUpdate {
      initial,
      ignore_when_equal,
      check_aged_same_mtime,
      appeared,
      is_symlink,
      now,
    } = opts;
    let norm = normalize_dir_path(entry);
    // A file-only scan observes the link itself without resolving its target.
    let should_remove_subdir = self.dirs.get(dir_id).is_some_and(|dw| {
      dw.directories
        .get(&norm)
        .is_some_and(|child| dw.nested_watching || !is_symlink || !child.is_known_symlink())
    });
    if should_remove_subdir {
      self.remove_subdir_entry(dir_id, &norm, initial, true, events, None);
    }

    let Some(dw) = self.dirs.get_mut(dir_id) else {
      return false;
    };
    if !initial
      && check_aged_same_mtime
      && let Some(old) = dw.files.get(entry)
      && old.time.is_some_and(|t| t.mtime == mtime)
      && mtime_to_millis(mtime).saturating_add(mtime_accuracy(mtime)) < now
    {
      return false;
    }

    let had_old = dw.files.get(entry).is_some_and(|rec| rec.time.is_some());
    let record = dw.files.entry(entry.clone()).or_default();
    if !record.set_time(mtime, initial, ignore_when_equal) {
      return false;
    }
    let safe_time = record
      .time
      .map_or_else(|| mtime_safe_time(mtime), |ft| ft.narrowed().safe_time);
    dw.removed_times.remove(entry);

    let kind = if !initial && appeared {
      ChangeKind::Add
    } else {
      ChangeKind::Change
    };
    if !had_old || !initial {
      events.push(DirEvent::EntryChanged {
        dir: dw.id,
        entry: entry.clone(),
        mtime: safe_time,
        raw_mtime: Some(mtime),
        initial,
        kind,
        is_symlink,
      });
    }
    if !initial || !had_old {
      events.push(DirEvent::DirChanged {
        dir: dw.id,
        item: entry.clone(),
        safe_time,
        initial,
        kind,
      });
    }
    true
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) fn sync_subdirectory(
    &mut self,
    dir_id: DirId,
    entry_path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    real_path: Option<InternedPath>,
    initial: bool,
    events: &mut Vec<DirEvent>,
  ) -> SubdirSync {
    let norm = normalize_dir_path(entry_path);
    enum SyncCheck {
      Missing,
      Skipped,
      Existing(ChildDirState),
      New { has_file_time: bool },
    }
    let check = match self.dirs.get(dir_id) {
      None => SyncCheck::Missing,
      Some(dw) if norm == dw.path => SyncCheck::Skipped,
      Some(dw) => match dw.directories.get(&norm).cloned() {
        Some(existing) => SyncCheck::Existing(existing),
        None => SyncCheck::New {
          has_file_time: dw.files.get(&norm).is_some_and(|r| r.time.is_some()),
        },
      },
    };

    let has_file_time = match check {
      SyncCheck::Missing | SyncCheck::Skipped => return SubdirSync::Skipped,
      SyncCheck::Existing(existing) => {
        return self.sync_existing_subdir(dir_id, existing, &norm, mtime, real_path, events);
      }
      SyncCheck::New { has_file_time } => has_file_time,
    };

    if has_file_time {
      self.remove_file_entry(dir_id, &norm, initial, true, events, None);
    }

    let should_attach = {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return SubdirSync::Skipped;
      };
      dw.removed_times.remove(&norm);
      dw.directories.insert(
        norm.clone(),
        ChildDirState::KnownOnly {
          real_path: real_path.clone(),
        },
      );

      if let Some(m) = mtime {
        mtime_accuracy(m);
      }
      let now = current_time();
      let birth_ms = mtime_to_millis(birthtime);
      let safe_time = if initial {
        now.min(birth_ms).saturating_add(fs_accuracy())
      } else {
        now
      };
      dw.directory_safe_times.insert(norm.clone(), safe_time);
      let target_safe_time = if initial && let Some(m) = mtime {
        safe_time.max(mtime_safe_time(m))
      } else {
        safe_time
      };
      if dw.entry_subs.contains_key(&norm) {
        let record = dw.files.entry(norm.clone()).or_default();
        let dir_mtime = if initial {
          match record.reported {
            ReportedBaseline::Directory(existing) => existing,
            ReportedBaseline::Unknown | ReportedBaseline::Present(_) | ReportedBaseline::Absent => {
              None
            }
          }
        } else {
          mtime
        };
        record.time = None;
        record.reported = ReportedBaseline::Directory(dir_mtime);
      } else {
        dw.clear_file(&norm, FileRecord::clear_present);
      }

      events.push(DirEvent::EntryChanged {
        dir: dw.id,
        entry: norm.clone(),
        mtime: target_safe_time,
        raw_mtime: mtime,
        initial,
        kind: ChangeKind::Add,
        is_symlink: false,
      });
      events.push(DirEvent::DirChanged {
        dir: dw.id,
        item: norm.clone(),
        safe_time,
        initial,
        kind: ChangeKind::AddDir,
      });
      dw.descends()
    };

    if should_attach {
      self.attach_nested_child(dir_id, norm, real_path, !initial);
    }
    SubdirSync::Appeared
  }

  fn sync_existing_subdir(
    &mut self,
    dir_id: DirId,
    existing: ChildDirState,
    norm: &InternedPath,
    mtime: Option<SystemTime>,
    real_path: Option<InternedPath>,
    events: &mut Vec<DirEvent>,
  ) -> SubdirSync {
    match existing {
      ChildDirState::KnownOnly {
        real_path: previous,
      } if previous == real_path => {
        if self.dirs.get(dir_id).is_some_and(DirNode::descends) {
          self.attach_nested_child(dir_id, norm.clone(), real_path, false);
        }
        SubdirSync::Existing
      }
      ChildDirState::Nested {
        followed_real_path, ..
      } if followed_real_path == real_path => SubdirSync::Existing,
      previous => {
        let scope = {
          let Some(dw) = self.dirs.get_mut(dir_id) else {
            return SubdirSync::Skipped;
          };
          if previous.is_known_symlink() {
            dw.clear_file(norm, |rec| rec.time = None);
          }
          dw.directories.insert(
            norm.clone(),
            ChildDirState::KnownOnly {
              real_path: real_path.clone(),
            },
          );
          let now = current_time();
          dw.directory_safe_times.insert(norm.clone(), now);
          if dw.entry_subs.contains_key(norm) {
            let record = dw.files.entry(norm.clone()).or_default();
            record.time = None;
            record.reported = ReportedBaseline::Directory(mtime);
          }
          events.push(DirEvent::EntryChanged {
            dir: dw.id,
            entry: norm.clone(),
            mtime: now,
            raw_mtime: mtime,
            initial: false,
            kind: ChangeKind::Change,
            is_symlink: false,
          });
          events.push(DirEvent::DirChanged {
            dir: dw.id,
            item: norm.clone(),
            safe_time: now,
            initial: false,
            kind: ChangeKind::Change,
          });
          dw.scope
        };

        if let ChildDirState::Nested {
          sub,
          followed_real_path,
        } = previous
        {
          if let (Some(scope), Some(old_real)) = (scope, followed_real_path) {
            self.release_scope_target(scope, &old_real, dir_id, norm);
          }
          self.close_sub(sub);
        } else if previous.is_known_symlink()
          && let Some(scope) = scope
          && let Some(scope_obj) = self.scopes.get_mut(scope)
        {
          scope_obj.forget_waiting(dir_id, Some(norm));
        }

        if self.dirs.get(dir_id).is_some_and(DirNode::descends) {
          self.attach_nested_child(dir_id, norm.clone(), real_path, true);
        }
        SubdirSync::Retargeted
      }
    }
  }

  pub(crate) fn set_missing(
    &mut self,
    dir_id: DirId,
    item: &InternedPath,
    initial: bool,
    events: &mut Vec<DirEvent>,
  ) -> bool {
    let norm = normalize_dir_path(item);
    let watched_sub = {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return false;
      };
      if dw.scan.is_initial() {
        dw.scan.record_initial_removed(&norm);
      }
      dw.symlink_file_targets
        .remove(&norm)
        .and_then(|binding| match binding.target {
          FileLinkTarget::Watched { sub, .. } => Some(sub),
          FileLinkTarget::Ignored(_) => None,
        })
    };
    if let Some(sub) = watched_sub {
      self.close_sub(sub);
    }
    let removed_dir = self.remove_subdir_entry(dir_id, &norm, initial, true, events, None);
    let mut removed_file = self.remove_file_entry(dir_id, item, initial, true, events, None);
    if item != &norm {
      removed_file |= self.remove_file_entry(dir_id, &norm, initial, true, events, None);
    }
    removed_dir || removed_file
  }

  fn remove_subdir_entry(
    &mut self,
    dir_id: DirId,
    norm: &InternedPath,
    initial: bool,
    emit_dir_changed: bool,
    events: &mut Vec<DirEvent>,
    close_stack: Option<&mut Vec<SubId>>,
  ) -> bool {
    let Some((old, scope)) = self.dirs.get_mut(dir_id).and_then(|dw| {
      let old = dw.directories.remove(norm)?;
      dw.directory_safe_times.remove(norm);
      dw.record_entry_removal(
        norm,
        ChangeKind::UnlinkDir,
        initial,
        emit_dir_changed,
        events,
      );
      Some((old, dw.scope))
    }) else {
      return false;
    };

    match old {
      ChildDirState::Nested {
        sub,
        followed_real_path,
      } => {
        if let (Some(scope), Some(real_path)) = (scope, followed_real_path) {
          self.release_scope_target(scope, &real_path, dir_id, norm);
        }
        if let Some(stack) = close_stack {
          stack.push(sub);
        } else {
          self.close_sub(sub);
        }
      }
      ChildDirState::KnownOnly { .. } => {
        if let Some(scope) = scope
          && let Some(scope_obj) = self.scopes.get_mut(scope)
        {
          scope_obj.forget_waiting(dir_id, Some(norm));
        }
      }
    }
    true
  }

  fn remove_file_entry(
    &mut self,
    dir_id: DirId,
    path: &InternedPath,
    initial: bool,
    emit_dir_changed: bool,
    events: &mut Vec<DirEvent>,
    close_stack: Option<&mut Vec<SubId>>,
  ) -> bool {
    let Some((watched_sub, had_record)) = self.dirs.get_mut(dir_id).map(|dw| {
      let watched_sub =
        dw.symlink_file_targets
          .remove(path)
          .and_then(|binding| match binding.target {
            FileLinkTarget::Watched { sub, .. } => Some(sub),
            FileLinkTarget::Ignored(_) => None,
          });
      let had_record = dw.files.get(path).is_some_and(|rec| rec.time.is_some());
      if !had_record {
        dw.clear_file(path, FileRecord::clear_present);
      } else {
        dw.record_entry_removal(path, ChangeKind::Unlink, initial, emit_dir_changed, events);
      }
      (watched_sub, had_record)
    }) else {
      return false;
    };

    if let Some(sub) = watched_sub {
      if let Some(stack) = close_stack {
        stack.push(sub);
      } else {
        self.close_sub(sub);
      }
    }
    had_record
  }

  pub(crate) fn on_directory_removed(
    &mut self,
    dir_id: DirId,
    gone: bool,
    events: &mut Vec<DirEvent>,
  ) {
    let mut close_stack = Vec::new();
    self.on_directory_removed_batched(dir_id, gone, events, &mut close_stack);
    self.close_subs(close_stack);
  }

  pub(crate) fn on_directory_removed_batched(
    &mut self,
    dir_id: DirId,
    gone: bool,
    events: &mut Vec<DirEvent>,
    close_stack: &mut Vec<SubId>,
  ) {
    {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return;
      };
      dw.exists = false;
      dw.removals += 1;
      dw.scan.cancel();
      dw.scan.clear_initial_removed();
    }
    self.clear_entries_on_removal(dir_id, false, events, close_stack);
    if let Some(dw) = self.dirs.get_mut(dir_id)
      && (!dw.scan.is_initial() || !dw.scan.is_scanning())
      && !dw.removal_reported
    {
      dw.removal_reported = true;
      events.push(DirEvent::DirRemoved { dir: dw.id });
    }
    self.enter_absent_state(dir_id, gone);
  }

  pub(crate) fn on_scan_unreadable(
    &mut self,
    dir_id: DirId,
    mode: ScanMode,
    gone: bool,
    events: &mut Vec<DirEvent>,
  ) {
    {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        return;
      };
      dw.exists = false;
      dw.removals += 1;
    }
    let mut close_stack = Vec::new();
    self.clear_entries_on_removal(dir_id, mode.is_initial(), events, &mut close_stack);
    let dir_path = {
      let Some(dw) = self.dirs.get_mut(dir_id) else {
        self.close_subs(close_stack);
        return;
      };
      dw.scan.mark_scan_finished();
      if mode.is_initial() {
        dw.scan.clear_pending_missing_checks();
        events.push(DirEvent::DirInitialMissing { dir: dw.id });
        if gone {
          for entry in dw.entry_subs.keys() {
            events.push(DirEvent::EntryInitialMissing {
              dir: dw.id,
              entry: entry.clone(),
            });
          }
        }
      } else {
        let pending = dw.scan.take_pending_missing_checks();
        if gone {
          for entry in pending {
            if dw.entry_subs.contains_key(&entry) {
              events.push(DirEvent::EntryInitialMissing { dir: dw.id, entry });
            }
          }
        }
        if !dw.removal_reported {
          dw.removal_reported = true;
          events.push(DirEvent::DirRemoved { dir: dw.id });
        }
      }
      dw.path.clone()
    };
    self.enter_absent_state(dir_id, gone);
    if gone {
      self.sweep_missing_ancestors(&dir_path);
    }
    self.close_subs(close_stack);
  }

  fn clear_entries_on_removal(
    &mut self,
    dir_id: DirId,
    initial: bool,
    events: &mut Vec<DirEvent>,
    close_stack: &mut Vec<SubId>,
  ) {
    let Some((dirs, files)) = self.dirs.get(dir_id).map(|dw| {
      (
        dw.directories.keys().cloned().collect::<Vec<_>>(),
        dw.files.keys().cloned().collect::<Vec<_>>(),
      )
    }) else {
      return;
    };
    for dir in dirs {
      self.remove_subdir_entry(dir_id, &dir, initial, false, events, Some(close_stack));
    }
    for file in files {
      self.remove_file_entry(dir_id, &file, initial, false, events, Some(close_stack));
    }
    let scope = if let Some(dw) = self.dirs.get_mut(dir_id) {
      for (_, binding) in dw.symlink_file_targets.drain() {
        if let FileLinkTarget::Watched { sub, .. } = binding.target {
          close_stack.push(sub);
        }
      }
      dw.scope
    } else {
      None
    };
    if let Some(scope) = scope
      && let Some(scope_obj) = self.scopes.get_mut(scope)
    {
      scope_obj.forget_waiting(dir_id, None);
    }
  }
}

impl DirNode {
  pub(crate) fn emit_existing_subdir_change(
    &mut self,
    norm: &InternedPath,
    mtime: Option<SystemTime>,
    is_watched_entry: bool,
    events: &mut Vec<DirEvent>,
  ) {
    let now = current_time();
    if is_watched_entry {
      self.directory_safe_times.insert(norm.clone(), now);
      events.push(DirEvent::EntryChanged {
        dir: self.id,
        entry: norm.clone(),
        mtime: now,
        raw_mtime: mtime,
        initial: false,
        kind: ChangeKind::Change,
        is_symlink: false,
      });
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: norm.clone(),
        safe_time: now,
        initial: false,
        kind: ChangeKind::Change,
      });
    } else if self.nested_watching {
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: norm.clone(),
        safe_time: now,
        initial: false,
        kind: ChangeKind::Change,
      });
    }
  }

  fn record_entry_removal(
    &mut self,
    path: &InternedPath,
    kind: ChangeKind,
    initial: bool,
    emit_dir_changed: bool,
    events: &mut Vec<DirEvent>,
  ) {
    if self.has_entry_sub(path) {
      self.mark_reported_absent(path);
    } else {
      self.clear_file(path, FileRecord::clear_present);
    }
    if !initial {
      self.record_removal_timestamp(path.clone());
    }
    events.push(DirEvent::EntryRemoved {
      dir: self.id,
      entry: path.clone(),
    });
    if !initial && emit_dir_changed {
      events.push(DirEvent::DirChanged {
        dir: self.id,
        item: path.clone(),
        safe_time: current_time(),
        initial,
        kind,
      });
    }
  }
}
