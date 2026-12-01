use std::{path::Path, time::SystemTime};

use rspack_paths::InternedPath;

use super::PathManager;
use crate::{time::mtime_accuracy, watcher_manager::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DemoteOutcome {
  /// Remains a context subdirectory under a surviving ancestor context.
  RemainsSubdirectory,
  /// Remains on disk as a file or unfollowed symlink under a surviving ancestor context.
  RemainsContextEntry,
  /// Absent from disk.
  MissingFromDisk,
}

impl PathManager {
  /// An event named `path` below a registered context: index it the way the
  /// scan would have (watchpack's `DirectoryWatcher.setFileTime` /
  /// `setDirectory` on a watch event). A file's record becomes the live
  /// observation; returns false, so the event is dropped, when its mtime is
  /// unchanged and older than the filesystem accuracy, like watchpack: only
  /// its attributes changed (an xattr, a `chmod`). A directory is scanned,
  /// since one moved in arrives as a single event with no events for what it
  /// already contains. Registered contexts absent until now that came back at
  /// or below `path` are rescanned, even when only an ancestor had the event.
  /// An event already `judged` a change — a file the scan found changed since
  /// the start time, or a registered path past its baseline check — skips the
  /// attribute-only check and keeps the record already written for it.
  pub async fn set_context_entry(&self, path: &InternedPath, judged: bool) -> bool {
    let norm = normalize_dir_path(path);
    let path = &norm;
    let recovered: Vec<InternedPath> = self
      .absent_directories
      .iter()
      .filter(|context| {
        context.starts_with(path.as_ref() as &Path) && os_dir_path(context).is_dir()
      })
      .map(|context| context.clone())
      .collect();
    if !recovered.is_empty() {
      for context in &recovered {
        self.absent_directories.remove(context);
      }
      self.scan_below(recovered, true, None).await;
    }

    let below_context = self.is_below_context(path);
    let registered_directory = self.watchers.is_explicit_context(path);
    if !registered_directory && !below_context {
      return true;
    }
    // Like watchpack's live events, `lstat`: a link is a file entry here even
    // with `followSymlinks`; only the scan descends into links.
    let Ok(metadata) = std::fs::symlink_metadata(os_dir_path(path)) else {
      return true;
    };
    if metadata.is_dir()
      && let Ok(mtime) = metadata.modified()
    {
      mtime_accuracy(mtime);
    }
    if !below_context {
      return true;
    }
    if metadata.is_dir() {
      let birthtime = metadata
        .created()
        .or_else(|_| metadata.modified())
        .unwrap_or_else(|_| SystemTime::now());
      let mtime = metadata.modified().ok();
      // Like watchpack's `setDirectory`, only a directory not known before is
      // scanned: an event on a known one, e.g. a `chmod`, changes nothing below.
      let added = self.record(path, || {
        self
          .watchers
          .record_directory(path, birthtime, mtime, false)
      });
      if added && !registered_directory {
        self.scan_below(vec![path.clone()], false, None).await;
      }
      return true;
    }
    if !metadata.is_symlink() || !self.follow_symlinks {
      self.watchers.clear_context_subdirectory(path);
    }
    let mtime = metadata.modified().or_else(|_| metadata.created()).ok();
    if judged || mtime.is_none() {
      self.record(path, || {
        self.watchers.record_context_file(path, None, false, false)
      });
      return true;
    }
    self.record(path, || {
      self.watchers.record_context_file(path, mtime, false, false)
    })
  }

  /// Handle an unregistered context directory: keep it as a subdirectory when
  /// still a directory below a surviving context, retain its own context-entry
  /// state when replaced by a file/symlink while sweeping strict descendants,
  /// or sweep the whole subtree immediately once it is absent from disk.
  pub(super) fn release_removed_context(&self, dir: &InternedPath) {
    let norm_dir = normalize_dir_path(dir);
    let absent = self.absent_directories.remove(dir).is_some();
    if self.watchers.is_explicit_context(&norm_dir) {
      return;
    }
    if absent {
      self.watchers.clear_event_time(&norm_dir);
      self.remove_file_times_under(&norm_dir);
      return;
    }
    if self.is_below_context(&norm_dir) {
      match self.demote_removed_directory(&norm_dir) {
        DemoteOutcome::RemainsSubdirectory => {}
        DemoteOutcome::RemainsContextEntry => {
          self.watchers.clear_event_time(&norm_dir);
          self.forget_context_entries_under(&norm_dir, true);
        }
        DemoteOutcome::MissingFromDisk => {
          self.watchers.clear_event_time(&norm_dir);
          self.remove_file_times_under(&norm_dir);
        }
      }
    } else {
      self.watchers.clear_event_time(&norm_dir);
      self.forget_context_entries_under(&norm_dir, false);
    }
  }

  /// Demote a directory subscription that was unregistered while still covered
  /// by an ancestor context: record it as a subdirectory, or clear any stale
  /// subdirectory link when it is a file/symlink or missing on disk (leaving
  /// its existing context file record or in-flight live event intact).
  pub(super) fn demote_removed_directory(&self, norm_dir: &InternedPath) -> DemoteOutcome {
    let os_path = os_dir_path(norm_dir);
    let Ok(lstat) = std::fs::symlink_metadata(&os_path) else {
      self.watchers.clear_context_subdirectory(norm_dir);
      return DemoteOutcome::MissingFromDisk;
    };
    let (is_dir, metadata) = if lstat.is_symlink() && self.follow_symlinks {
      let Ok(target_meta) = std::fs::metadata(&os_path) else {
        // Under `followSymlinks`, a dangling symlink remains a file entry under its parent context.
        self.watchers.clear_context_subdirectory(norm_dir);
        return DemoteOutcome::RemainsContextEntry;
      };
      (target_meta.is_dir(), target_meta)
    } else {
      (lstat.is_dir(), lstat)
    };
    if is_dir {
      let dir_mtime = metadata.modified().ok();
      let birthtime = metadata
        .created()
        .ok()
        .or(dir_mtime)
        .unwrap_or(SystemTime::UNIX_EPOCH);
      // Demotion does not notify the build; keep mtime unconfirmed so a queued live event is not deduplicated (#61).
      self.record(norm_dir, || {
        self
          .watchers
          .record_directory(norm_dir, birthtime, None, true)
      });
      DemoteOutcome::RemainsSubdirectory
    } else {
      self.watchers.clear_context_subdirectory(norm_dir);
      DemoteOutcome::RemainsContextEntry
    }
  }

  /// A context was unregistered: forget what its scan found below it, except
  /// what another still-registered context also covers. When `keep_root_context_entry`
  /// is set, `dir` itself is a file/symlink below an ancestor context and stays
  /// tracked as that context's entry while strict descendants below `dir` are
  /// only preserved if covered by a nested explicit context inside `dir`.
  pub(super) fn forget_context_entries_under(
    &self,
    dir: &InternedPath,
    keep_root_context_entry: bool,
  ) {
    let norm_dir = normalize_dir_path(dir);
    if self.watchers.is_explicit_context(&norm_dir) {
      return;
    }
    let _index = self.lock_index();
    let mut subtree = Vec::new();
    let mut pending = vec![norm_dir.clone()];
    while let Some(path) = pending.pop() {
      if let Some(children) = self.recorded_children.get(&path) {
        pending.extend(children.iter().cloned());
      }
      subtree.push(path);
    }
    for path in &subtree {
      let covered_by_surviving_context = if *path == norm_dir {
        keep_root_context_entry && self.is_below_context(path)
      } else if keep_root_context_entry {
        self.is_below_context_within(&norm_dir, path)
      } else {
        self.is_below_context(path)
      };
      if covered_by_surviving_context {
        continue;
      }
      if self.watchers.is_explicit_context(path) {
        // A directory symlink can still export both its scanned file time and its own context.
        self
          .watchers
          .remove_member(path, true, MemberRemoval::DetachParentContext);
        self.unlink_unrecorded(path);
        continue;
      }
      let keep = self.files.all.contains(path) || self.missing.all.contains(path);
      let removal = if keep {
        MemberRemoval::KeepRegisteredFile
      } else {
        MemberRemoval::Clear {
          record_removed_time: false,
        }
      };
      let removed = self.watchers.remove_member(path, true, removal);
      if removed.file && !keep {
        self.file_times.clear(path, |record| record.time = None);
      }
      if removed.directory {
        self.watchers.clear_event_time(path);
      }
      self.unlink_unrecorded(path);
    }
    self.watchers.update_watcher(&norm_dir, |_| {});
  }

  pub(super) fn retain_registered_context(&self, path: &InternedPath) {
    let _index = self.lock_index();
    let mut child = normalize_dir_path(path);
    while let Some(parent) = child
      .parent()
      .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
    {
      let inserted = self
        .registered_context_children
        .entry(parent.clone())
        .or_default()
        .insert(child);
      if !inserted {
        break;
      }
      child = parent;
    }
  }

  pub(super) fn release_registered_context(&self, path: &InternedPath) {
    let _index = self.lock_index();
    let mut child = normalize_dir_path(path);
    while !self.watchers.is_explicit_context(&child)
      && !self.registered_context_children.contains_key(&child)
    {
      let Some(parent) = child
        .parent()
        .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
      else {
        return;
      };
      let emptied = match self.registered_context_children.get_mut(&parent) {
        Some(mut siblings) => siblings.remove(&child) && siblings.is_empty(),
        None => false,
      };
      if !emptied {
        return;
      }
      self
        .registered_context_children
        .remove_if(&parent, |_, siblings| siblings.is_empty());
      child = parent;
    }
  }

  pub(super) fn mark_contexts_absent_under(&self, norm_dir: &InternedPath) {
    let mut pending = vec![norm_dir.clone()];
    while let Some(dir) = pending.pop() {
      for context in self.watchers.logical_directories(&dir) {
        self.absent_directories.insert(context);
      }
      if let Some(children) = self.registered_context_children.get(&dir) {
        pending.extend(children.iter().cloned());
      }
    }
  }
}
