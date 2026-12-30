use std::time::SystemTime;

use rspack_paths::InternedPath;
use rspack_util::time::current_time;

use super::{
  dir_node::{ChildDirState, DirNode, FileLinkTarget},
  types::{ChangeKind, DirEffect, DirEvent},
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

impl DirNode {
  pub(crate) fn set_file_time(
    &mut self,
    entry: &InternedPath,
    mtime: SystemTime,
    opts: FileTimeUpdate,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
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
    if let Some(child) = self.directories.get(&norm)
      && (self.nested_watching || !is_symlink || !child.is_known_symlink())
    {
      self.remove_subdir_entry(&norm, initial, true, events, effects);
    }

    if !initial
      && check_aged_same_mtime
      && let Some(old) = self.files.get(entry)
      && old.time.is_some_and(|t| t.mtime == mtime)
      && mtime_to_millis(mtime).saturating_add(mtime_accuracy(mtime)) < now
    {
      return false;
    }

    let had_old = self.files.get(entry).is_some_and(|rec| rec.time.is_some());
    let record = self.files.entry(entry.clone()).or_default();
    if !record.set_time(mtime, initial, ignore_when_equal) {
      return false;
    }
    let safe_time = record
      .time
      .map_or_else(|| mtime_safe_time(mtime), |ft| ft.narrowed().safe_time);
    self.removed_times.remove(entry);

    let kind = if !initial && appeared {
      ChangeKind::Add
    } else {
      ChangeKind::Change
    };
    if !had_old || !initial {
      events.push(DirEvent::EntryChanged {
        dir: self.id,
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
        dir: self.id,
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
    entry_path: &InternedPath,
    birthtime: SystemTime,
    mtime: Option<SystemTime>,
    real_path: Option<InternedPath>,
    initial: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> SubdirSync {
    let norm = normalize_dir_path(entry_path);
    if norm == self.path {
      return SubdirSync::Skipped;
    }
    if let Some(existing) = self.directories.get(&norm).cloned() {
      return self.sync_existing_subdir(existing, &norm, mtime, real_path, events, effects);
    }
    if self.files.get(&norm).is_some_and(|r| r.time.is_some()) {
      self.remove_file_entry(&norm, initial, true, events, effects);
    }

    self.removed_times.remove(&norm);
    self.directories.insert(
      norm.clone(),
      ChildDirState::KnownOnly {
        real_path: real_path.clone(),
      },
    );
    self.queue_child_attach(&norm, real_path, !initial, effects);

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
    self.directory_safe_times.insert(norm.clone(), safe_time);
    let target_safe_time = if initial && let Some(m) = mtime {
      safe_time.max(mtime_safe_time(m))
    } else {
      safe_time
    };
    if self.entry_subs.contains_key(&norm) {
      let record = self.files.entry(norm.clone()).or_default();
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
      self.clear_file(&norm, FileRecord::clear_present);
    }

    events.push(DirEvent::EntryChanged {
      dir: self.id,
      entry: norm.clone(),
      mtime: target_safe_time,
      raw_mtime: mtime,
      initial,
      kind: ChangeKind::Add,
      is_symlink: false,
    });
    events.push(DirEvent::DirChanged {
      dir: self.id,
      item: norm,
      safe_time,
      initial,
      kind: ChangeKind::AddDir,
    });
    SubdirSync::Appeared
  }

  fn sync_existing_subdir(
    &mut self,
    existing: ChildDirState,
    norm: &InternedPath,
    mtime: Option<SystemTime>,
    real_path: Option<InternedPath>,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> SubdirSync {
    match existing {
      ChildDirState::KnownOnly {
        real_path: previous,
      } if previous == real_path => {
        self.queue_child_attach(norm, real_path, false, effects);
        SubdirSync::Existing
      }
      ChildDirState::Nested {
        followed_real_path, ..
      } if followed_real_path == real_path => SubdirSync::Existing,
      previous => {
        if let ChildDirState::Nested {
          sub,
          followed_real_path,
        } = previous
        {
          effects.push(DirEffect::CloseSub(sub));
          if let (Some(scope), Some(old_real)) = (self.scope, followed_real_path) {
            effects.push(DirEffect::ReleaseSymlinkScopeTarget {
              scope,
              real_path: old_real,
              entry_path: norm.clone(),
            });
          }
        } else if previous.is_known_symlink() {
          self.clear_file(norm, |rec| rec.time = None);
          if let Some(scope) = self.scope {
            effects.push(DirEffect::ForgetWaitingSymlink {
              scope,
              dir: self.id,
              entry_path: Some(norm.clone()),
            });
          }
        }
        self.directories.insert(
          norm.clone(),
          ChildDirState::KnownOnly {
            real_path: real_path.clone(),
          },
        );
        self.queue_child_attach(norm, real_path, true, effects);
        let now = current_time();
        self.directory_safe_times.insert(norm.clone(), now);
        if self.entry_subs.contains_key(norm) {
          let record = self.files.entry(norm.clone()).or_default();
          record.time = None;
          record.reported = ReportedBaseline::Directory(mtime);
        }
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
        SubdirSync::Retargeted
      }
    }
  }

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

  pub(crate) fn set_missing(
    &mut self,
    item: &InternedPath,
    initial: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> bool {
    let norm = normalize_dir_path(item);
    if self.scan.is_initial() {
      self.scan.record_initial_removed(&norm);
    }
    if let Some(binding) = self.symlink_file_targets.remove(&norm)
      && let FileLinkTarget::Watched { sub, .. } = binding.target
    {
      effects.push(DirEffect::CloseSub(sub));
    }
    let removed_dir = self.remove_subdir_entry(&norm, initial, true, events, effects);
    let mut removed_file = self.remove_file_entry(item, initial, true, events, effects);
    if item != &norm {
      removed_file |= self.remove_file_entry(&norm, initial, true, events, effects);
    }
    removed_dir || removed_file
  }

  fn remove_subdir_entry(
    &mut self,
    norm: &InternedPath,
    initial: bool,
    emit_dir_changed: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> bool {
    let Some(old) = self.directories.remove(norm) else {
      return false;
    };
    self.directory_safe_times.remove(norm);
    match old {
      ChildDirState::Nested {
        sub,
        followed_real_path,
      } => {
        effects.push(DirEffect::CloseSub(sub));
        if let (Some(scope), Some(real_path)) = (self.scope, followed_real_path) {
          effects.push(DirEffect::ReleaseSymlinkScopeTarget {
            scope,
            real_path,
            entry_path: norm.clone(),
          });
        }
      }
      ChildDirState::KnownOnly { .. } => {
        if let Some(scope) = self.scope {
          effects.push(DirEffect::ForgetWaitingSymlink {
            scope,
            dir: self.id,
            entry_path: Some(norm.clone()),
          });
        }
      }
    }
    self.record_entry_removal(
      norm,
      ChangeKind::UnlinkDir,
      initial,
      emit_dir_changed,
      events,
    );
    true
  }

  fn remove_file_entry(
    &mut self,
    path: &InternedPath,
    initial: bool,
    emit_dir_changed: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) -> bool {
    if let Some(binding) = self.symlink_file_targets.remove(path)
      && let FileLinkTarget::Watched { sub, .. } = binding.target
    {
      effects.push(DirEffect::CloseSub(sub));
    }
    let had_record = self.files.get(path).is_some_and(|rec| rec.time.is_some());
    if !had_record {
      self.clear_file(path, FileRecord::clear_present);
      return false;
    }
    self.record_entry_removal(path, ChangeKind::Unlink, initial, emit_dir_changed, events);
    true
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

  pub(crate) fn on_directory_removed(
    &mut self,
    gone: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    self.exists = false;
    self.removals += 1;
    self.scan.cancel();
    self.scan.clear_initial_removed();
    self.clear_entries_on_removal(false, events, effects);
    if (!self.scan.is_initial() || !self.scan.is_scanning()) && !self.removal_reported {
      self.removal_reported = true;
      events.push(DirEvent::DirRemoved { dir: self.id });
    }
    effects.push(DirEffect::EnterAbsentState { dir: self.id, gone });
  }

  pub(crate) fn on_scan_unreadable(
    &mut self,
    mode: ScanMode,
    gone: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    self.exists = false;
    self.removals += 1;
    self.clear_entries_on_removal(mode.is_initial(), events, effects);
    self.scan.mark_scan_finished();
    if mode.is_initial() {
      self.scan.clear_pending_missing_checks();
      events.push(DirEvent::DirInitialMissing { dir: self.id });
      if gone {
        for entry in self.entry_subs.keys() {
          events.push(DirEvent::EntryInitialMissing {
            dir: self.id,
            entry: entry.clone(),
          });
        }
      }
    } else {
      let pending = self.scan.take_pending_missing_checks();
      if gone {
        for entry in pending {
          if self.entry_subs.contains_key(&entry) {
            events.push(DirEvent::EntryInitialMissing {
              dir: self.id,
              entry,
            });
          }
        }
      }
      if !self.removal_reported {
        self.removal_reported = true;
        events.push(DirEvent::DirRemoved { dir: self.id });
      }
    }
    effects.push(DirEffect::EnterAbsentState { dir: self.id, gone });
    if gone {
      effects.push(DirEffect::SweepMissingAncestors {
        start: self.path.clone(),
      });
    }
  }

  fn clear_entries_on_removal(
    &mut self,
    initial: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    let dirs: Vec<_> = self.directories.keys().cloned().collect();
    for dir in dirs {
      self.remove_subdir_entry(&dir, initial, false, events, effects);
    }
    let files: Vec<_> = self.files.keys().cloned().collect();
    for file in files {
      self.remove_file_entry(&file, initial, false, events, effects);
    }
    for (_, binding) in self.symlink_file_targets.drain() {
      if let FileLinkTarget::Watched { sub, .. } = binding.target {
        effects.push(DirEffect::CloseSub(sub));
      }
    }
    if let Some(scope) = self.scope {
      effects.push(DirEffect::ForgetWaitingSymlink {
        scope,
        dir: self.id,
        entry_path: None,
      });
    }
  }

  /// Tears down cached subdirectory state after this directory was replaced in-place on disk.
  ///
  /// Subdirectories that still exist are detached quietly so the following incremental scan
  /// re-attaches them against the new directory tree without emitting a spurious removal;
  /// subdirectories that disappeared are marked missing immediately.
  pub(crate) fn detach_replaced_subdirs(
    &mut self,
    follow_symlinks: bool,
    events: &mut Vec<DirEvent>,
    effects: &mut Vec<DirEffect>,
  ) {
    let subdirs: Vec<_> = self.directories.keys().cloned().collect();
    for subdir in subdirs {
      let (is_dir, is_symlink, _) =
        crate::time::probe_directory(crate::paths::os_dir_path(&subdir).as_ref());
      if is_dir && (follow_symlinks || !is_symlink) {
        if let Some(old) = self.directories.remove(&subdir)
          && let ChildDirState::Nested {
            sub,
            followed_real_path,
          } = old
        {
          effects.push(DirEffect::CloseSub(sub));
          if let (Some(scope), Some(real_path)) = (self.scope, followed_real_path) {
            effects.push(DirEffect::ReleaseSymlinkScopeTarget {
              scope,
              real_path,
              entry_path: subdir.clone(),
            });
          }
        }
        self.directory_safe_times.remove(&subdir);
      } else {
        self.set_missing(&subdir, false, events, effects);
      }
    }
    if let Some(scope) = self.scope {
      effects.push(DirEffect::ForgetWaitingSymlink {
        scope,
        dir: self.id,
        entry_path: None,
      });
    }
  }
}
