use std::{path::PathBuf, time::SystemTime};

use rspack_paths::InternedPath;
use rspack_util::time::system_time_to_millis;

use super::PathManager;
use crate::time::{mtime_accuracy, mtime_safe_time};

impl PathManager {
  /// watchpack's initial scan of a `DirectoryWatcher`, for this cycle's newly
  /// registered contexts: index every file and subdirectory below them, so
  /// `collect_time_info_entries` reports them like watchpack does. A path the
  /// live watch already observed with the same mtime keeps its record.
  ///
  /// Returns the files that changed since `start_time` (watchpack's
  /// `checkStartTime`): they changed before the watch was active, so no event
  /// will come for them.
  pub async fn scan_contexts(&self, start_time: SystemTime) -> Vec<InternedPath> {
    let contexts: Vec<InternedPath> = self
      .directories
      .added
      .iter()
      .map(|path| path.clone())
      .collect();
    self
      .scan_below(contexts, false, Some(system_time_to_millis(start_time)))
      .await
  }

  /// Index every file and subdirectory below `roots`, minus what `ignored`
  /// excludes (watchpack's `DirectoryWatcher` initial scan). Roots that are
  /// `recovered` contexts coming back are rescanned like watchpack's
  /// `doScan(false)`: the files directly in them are stamped with the
  /// observation time, since one changed while away may have kept its mtime.
  /// Returns the files whose safe time is at or after `changed_since`.
  pub(super) async fn scan_below(
    &self,
    roots: Vec<InternedPath>,
    recovered: bool,
    changed_since: Option<u64>,
  ) -> Vec<InternedPath> {
    let mut changed = Vec::new();
    // Each directory carries the real paths of the directories above it: with
    // `followSymlinks`, a link back into its own ancestry is a loop, while two
    // links to one directory are two aliases, each scanned.
    let mut pending: Vec<(InternedPath, Vec<PathBuf>, bool)> = roots
      .into_iter()
      .map(|root| (root, Vec::new(), recovered))
      .collect();
    while let Some((dir, mut ancestry, observed)) = pending.pop() {
      let dir_os = crate::watcher_manager::os_dir_path(&dir);
      if self.follow_symlinks {
        let Ok(real) = std::fs::canonicalize(&dir_os) else {
          continue;
        };
        if ancestry.contains(&real) {
          continue;
        }
        ancestry.push(real);
      }
      self.watch_dir_before_scan(&dir);
      let Ok(entries) = std::fs::read_dir(&dir_os) else {
        continue;
      };
      for entry in entries.flatten() {
        let path = InternedPath::from(entry.path());
        if self.is_ignored_path(path.as_ref()).await {
          continue;
        }
        let Ok(metadata) = Self::scan_metadata(ancestry.last(), &path) else {
          continue;
        };
        if metadata.is_dir() {
          let birthtime = metadata
            .created()
            .or_else(|_| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
          let mtime = metadata.modified().ok();
          if let Some(mtime) = mtime {
            mtime_accuracy(mtime);
          }
          // watchpack's initial `setDirectory` checks the birthtime after `mtime_accuracy` narrows `FS_ACCURACY`.
          let dir_changed = changed_since.is_some_and(|since| mtime_safe_time(birthtime) >= since);
          // Only a scanned directory that actually emits a change event establishes an mtime baseline (#60).
          let baseline_mtime = if dir_changed { mtime } else { None };
          self.record(&path, || {
            self
              .watchers
              .record_directory(&path, birthtime, baseline_mtime, true)
          });
          if self.forget_if_orphaned(&path) {
            break;
          }
          if dir_changed {
            changed.push(path.clone());
          }
          pending.push((path, ancestry.clone(), false));
        } else if let Ok(mtime) = metadata.modified().or_else(|_| metadata.created()) {
          self.record(&path, || {
            self
              .watchers
              .record_context_file(&path, Some(mtime), !observed, true)
          });
          let registered = self.files.all.contains(&path) || self.missing.all.contains(&path);
          if self.forget_if_orphaned(&path) {
            break;
          }
          if !registered && changed_since.is_some_and(|since| mtime_safe_time(mtime) >= since) {
            changed.push(path);
          }
        }
      }
    }
    changed
  }

  fn watch_dir_before_scan(&self, dir: &InternedPath) {
    let Some(source) = self.source.get().and_then(std::sync::Weak::upgrade) else {
      return;
    };
    if !source.is_non_recursive() {
      return;
    }
    let norm = crate::watcher_manager::normalize_dir_path(dir);
    let is_subdir = self
      .watchers
      .get(&norm)
      .is_some_and(|watcher| watcher.parent_context.is_some());
    if is_subdir {
      if let Err(err) = source.watch_context_subdirs(&[norm]) {
        tracing::warn!(
          target: "rspack_watcher::scan",
          path = ?dir,
          "failed to watch context subdirectory before scan: {err:?}",
        );
      }
    } else if let Err(err) = source.refresh_dir_watches_under(&norm) {
      tracing::warn!(
        target: "rspack_watcher::scan",
        path = ?dir,
        "failed to refresh context watch before scan: {err:?}",
      );
    }
  }

  /// The scan awaits the `ignored` predicate, so it can outlive the context it
  /// indexes: the next watch cycle may unregister it meanwhile, like watchpack
  /// closing a `DirectoryWatcher`. A record is written first and checked
  /// after, so it either sees the context gone here or is swept by the
  /// unregistering `update()`.
  fn forget_if_orphaned(&self, path: &InternedPath) -> bool {
    if self.is_below_context(path) {
      return false;
    }
    let _index = self.lock_index();
    if self.is_below_context(path) {
      return false;
    }
    let keep = self.files.all.contains(path) || self.missing.all.contains(path);
    let removal = if keep {
      crate::watcher_manager::MemberRemoval::KeepRegisteredFile
    } else {
      crate::watcher_manager::MemberRemoval::Clear {
        record_removed_time: false,
      }
    };
    self.watchers.remove_member(path, true, removal);
    if !keep {
      self.file_times.clear(path, |record| record.time = None);
    }
    if !self.watchers.is_explicit_context(path) {
      self.watchers.clear_event_time(path);
    }
    self.unlink_unrecorded(path);
    true
  }

  /// A scanned entry's metadata. `real_dir`, the real path of the directory
  /// being scanned, is known only with `followSymlinks`; a link is then
  /// followed like watchpack's scan does, except a dangling link, one into its
  /// own directory, or one back above itself: those are recorded as
  /// themselves (`lstat`).
  fn scan_metadata(
    real_dir: Option<&PathBuf>,
    path: &InternedPath,
  ) -> std::io::Result<std::fs::Metadata> {
    let os_path = crate::watcher_manager::os_dir_path(path);
    let own = std::fs::symlink_metadata(&os_path)?;
    let Some(real_dir) = real_dir.filter(|_| own.file_type().is_symlink()) else {
      return Ok(own);
    };
    let Ok(target) = std::fs::canonicalize(&os_path) else {
      return Ok(own);
    };
    let into_own_directory = target.parent() == Some(real_dir.as_path());
    let above_itself = path
      .file_name()
      .is_some_and(|name| real_dir.join(name).starts_with(&target));
    if into_own_directory || above_itself {
      return Ok(own);
    }
    // Like watchpack, only a link to a directory takes the target's metadata;
    // a link to a file keeps its own mtime.
    match std::fs::metadata(&target) {
      Ok(metadata) if metadata.is_dir() => Ok(metadata),
      _ => Ok(own),
    }
  }
}
