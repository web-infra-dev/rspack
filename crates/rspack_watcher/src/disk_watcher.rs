use std::{sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, Watcher,
  event::{ModifyKind, RenameMode},
};
#[cfg(target_os = "linux")]
use rspack_paths::Utf8Path as Path;
use rspack_paths::{AssertUtf8, InternedPath};
#[cfg(target_os = "linux")]
use rspack_util::fx_hash::FxHashMap;
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{FsEventKind, WatchPattern, trigger, watcher_manager::*};

/// `DiskWatcher` is responsible for managing the underlying file system watcher
/// and keeping track of the currently watched paths.
pub struct DiskWatcher {
  /// The actual file system watcher from the `notify` crate.
  inner: Option<RecommendedWatcher>,
  /// A set of pattern that are currently being watched.
  watch_patterns: HashSet<WatchPattern>,
  /// On Linux, `inotify_add_watch` returns the same kernel watch descriptor for
  /// symlinks and their target directory. Tracking `(dev, ino)` lets `watch()`
  /// detect when unwatching a stale symlink invalidated a surviving directory's
  /// shared kernel descriptor so it is immediately re-watched.
  #[cfg(target_os = "linux")]
  watched_inodes: FxHashMap<InternedPath, (u64, u64)>,
  #[cfg(target_os = "linux")]
  inode_watch_counts: FxHashMap<(u64, u64), usize>,
}

impl DiskWatcher {
  /// Creates a new `DiskWatcher` with the given configuration and trigger.
  pub fn new(
    _follow_symlinks: bool,
    poll_interval: Option<u32>,
    trigger: Arc<trigger::Trigger>,
  ) -> Self {
    let config = match poll_interval {
      Some(poll) => notify::Config::default()
        .with_follow_symlinks(false)
        .with_poll_interval(Duration::from_millis(u64::from(poll))),
      None => notify::Config::default().with_follow_symlinks(false),
    };

    let inner = RecommendedWatcher::new(
      move |result: notify::Result<Event>| match result {
        Ok(event) => handle_event(event, &trigger),

        Err(e) => {
          tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {e:?}");
          eprintln!("Error in file watcher: {e:?}",);
        }
      },
      config,
    )
    .expect("Failed to create disk watcher");

    DiskWatcher {
      inner: Some(inner),
      watch_patterns: HashSet::default(),
      #[cfg(target_os = "linux")]
      watched_inodes: FxHashMap::default(),
      #[cfg(target_os = "linux")]
      inode_watch_counts: FxHashMap::default(),
    }
  }

  #[cfg(target_os = "linux")]
  fn record_linux_inode(&mut self, path: &InternedPath, os_path: &Path) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = std::fs::metadata(os_path) {
      let inode = (meta.dev(), meta.ino());
      if let Some(prev) = self.watched_inodes.insert(path.clone(), inode) {
        self.decrement_inode_count(prev);
      }
      *self.inode_watch_counts.entry(inode).or_default() += 1;
    }
  }

  #[cfg(target_os = "linux")]
  fn decrement_inode_count(&mut self, inode: (u64, u64)) -> usize {
    if let Some(count) = self.inode_watch_counts.get_mut(&inode) {
      *count = count.saturating_sub(1);
      if *count == 0 {
        self.inode_watch_counts.remove(&inode);
        return 0;
      }
      return *count;
    }
    0
  }

  #[cfg(target_os = "linux")]
  fn remove_linux_inode(&mut self, path: &InternedPath) -> Option<(u64, u64)> {
    let inode = self.watched_inodes.remove(path)?;
    let remaining = self.decrement_inode_count(inode);
    (remaining > 0).then_some(inode)
  }

  /// Watches the given path with the specified recursive mode.
  ///
  /// Applies pattern updates make-before-break (watching new patterns before
  /// unwatching stale ones) so watch root transitions do not leave an
  /// unwatched gap. On macOS, updates are batched through `paths_mut()` so
  /// `FSEventStream` restarts at most once per `watch()` call.
  ///
  /// # Returns
  ///
  /// * `rspack_error::Result<()>` - Ok if successful, otherwise an error.
  pub fn watch(
    &mut self,
    patterns: impl Iterator<Item = WatchPattern>,
  ) -> rspack_error::Result<()> {
    let new_patterns: HashSet<WatchPattern> = patterns
      .map(|pattern| WatchPattern {
        path: normalize_dir_path(&pattern.path),
        mode: pattern.mode,
      })
      .collect();

    let new_paths = new_patterns.iter().map(|p| &p.path).collect::<HashSet<_>>();

    let stale_paths: HashSet<InternedPath> = self
      .watch_patterns
      .iter()
      .filter(|p| !new_paths.contains(&p.path))
      .map(|p| p.path.clone())
      .collect();

    let patterns_to_add: Vec<WatchPattern> = new_patterns
      .iter()
      .filter(|p| !self.watch_patterns.contains(*p))
      .cloned()
      .collect();

    if stale_paths.is_empty() && patterns_to_add.is_empty() {
      return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
      self.apply_watch_diff_macos(&stale_paths, &patterns_to_add)
    }

    #[cfg(not(target_os = "macos"))]
    {
      self.apply_watch_diff_default(&stale_paths, &patterns_to_add)
    }
  }

  #[cfg(target_os = "macos")]
  fn apply_watch_diff_macos(
    &mut self,
    stale_paths: &HashSet<InternedPath>,
    patterns_to_add: &[WatchPattern],
  ) -> rspack_error::Result<()> {
    let Some(watcher) = &mut self.inner else {
      self
        .watch_patterns
        .retain(|p| !stale_paths.contains(&p.path));
      for pattern in patterns_to_add {
        self.watch_patterns.retain(|p| p.path != pattern.path);
        self.watch_patterns.insert(pattern.clone());
      }
      return Ok(());
    };

    let mut paths = watcher.paths_mut();
    let mut add_err: Option<notify::Error> = None;
    let mut added_paths: HashSet<InternedPath> = HashSet::default();
    let mut added_patterns: Vec<WatchPattern> = Vec::with_capacity(patterns_to_add.len());

    // Add new patterns before removing stale ones. If any addition fails
    // (for example `PathNotFound`), keep existing stale watches intact and
    // still commit so the FSEventStream resumes running.
    for pattern in patterns_to_add {
      let mode_changed = self
        .watch_patterns
        .iter()
        .any(|p| p.path == pattern.path && p.mode != pattern.mode);
      let os_path = os_dir_path(&pattern.path);
      if mode_changed {
        let _ = paths.remove(os_path.as_std_path());
      }
      match paths.add(os_path.as_std_path(), pattern.mode) {
        Ok(()) => {
          added_paths.insert(pattern.path.clone());
          added_patterns.push(pattern.clone());
        }
        Err(e) => {
          if mode_changed {
            self.watch_patterns.retain(|p| p.path != pattern.path);
          }
          add_err = Some(e);
          break;
        }
      }
    }

    if !added_paths.is_empty() {
      self
        .watch_patterns
        .retain(|p| !added_paths.contains(&p.path));
      self.watch_patterns.extend(added_patterns);
    }

    if add_err.is_none() && !stale_paths.is_empty() {
      for path in stale_paths {
        if let Err(e) = paths.remove(os_dir_path(path).as_std_path())
          && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(
            target: "rspack_watcher::disk_watcher",
            path = ?path,
            "failed to unwatch stale path: {e:?}",
          );
        }
      }
      self
        .watch_patterns
        .retain(|p| !stale_paths.contains(&p.path));
    }

    let commit_result = paths.commit();
    if let Some(e) = add_err {
      return Err(rspack_error::error!(e.to_string()));
    }
    commit_result.map_err(|e| rspack_error::error!(e.to_string()))?;
    Ok(())
  }

  #[cfg(not(target_os = "macos"))]
  fn apply_watch_diff_default(
    &mut self,
    stale_paths: &HashSet<InternedPath>,
    patterns_to_add: &[WatchPattern],
  ) -> rspack_error::Result<()> {
    // 1. Make: watch new patterns first so old and new watches overlap with no
    //    unwatched gap on Windows (`ReadDirectoryChangesW`) or Linux (`inotify`).
    let mut added_paths: HashSet<InternedPath> = HashSet::default();
    let mut added_patterns: Vec<WatchPattern> = Vec::with_capacity(patterns_to_add.len());
    let mut add_err: Option<notify::Error> = None;

    for pattern in patterns_to_add {
      let os_path = os_dir_path(&pattern.path);
      if let Some(watcher) = &mut self.inner
        && let Err(e) = watcher.watch(os_path.as_std_path(), pattern.mode)
      {
        add_err = Some(e);
        break;
      }

      #[cfg(target_os = "linux")]
      self.record_linux_inode(&pattern.path, &os_path);
      added_paths.insert(pattern.path.clone());
      added_patterns.push(pattern.clone());
    }

    if !added_paths.is_empty() {
      self
        .watch_patterns
        .retain(|p| !added_paths.contains(&p.path));
      self.watch_patterns.extend(added_patterns);
    }

    if let Some(e) = add_err {
      return Err(rspack_error::error!(e.to_string()));
    }

    // 2. Break: unwatch stale paths only after every new pattern is active.
    #[cfg(target_os = "linux")]
    let mut invalidated_inodes: HashSet<(u64, u64)> = HashSet::default();

    for path in stale_paths {
      // A failed unwatch must not stop cleanup. For example, on Linux `notify`
      // can return `EINVAL` for a subdirectory deleted while its parent was
      // watched recursively (https://github.com/notify-rs/notify/issues/709).
      if let Some(watcher) = &mut self.inner
        && let Err(e) = watcher.unwatch(os_dir_path(path).as_std_path())
        && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
      {
        tracing::warn!(
          target: "rspack_watcher::disk_watcher",
          path = ?path,
          "failed to unwatch stale path: {e:?}",
        );
      }
      #[cfg(target_os = "linux")]
      if let Some(shared_inode) = self.remove_linux_inode(path) {
        invalidated_inodes.insert(shared_inode);
      }
    }

    self
      .watch_patterns
      .retain(|p| !stale_paths.contains(&p.path));

    // 3. On Linux, unwatching a stale path whose `(dev, ino)` is shared with a
    //    surviving watch drops their shared kernel watch descriptor; re-watch
    //    every affected surviving pattern immediately.
    #[cfg(target_os = "linux")]
    if !invalidated_inodes.is_empty() {
      let rewatch_patterns: Vec<WatchPattern> = self
        .watch_patterns
        .iter()
        .filter(|p| {
          self
            .watched_inodes
            .get(&p.path)
            .is_some_and(|inode| invalidated_inodes.contains(inode))
        })
        .cloned()
        .collect();
      let rewatch_paths: HashSet<InternedPath> =
        rewatch_patterns.iter().map(|p| p.path.clone()).collect();
      for path in &rewatch_paths {
        let _ = self.remove_linux_inode(path);
      }
      self
        .watch_patterns
        .retain(|p| !rewatch_paths.contains(&p.path));

      for pattern in rewatch_patterns {
        let os_path = os_dir_path(&pattern.path);
        if let Some(watcher) = &mut self.inner {
          watcher
            .watch(os_path.as_std_path(), pattern.mode)
            .map_err(|e| rspack_error::error!(e.to_string()))?;
        }
        self.record_linux_inode(&pattern.path, &os_path);
        self.watch_patterns.insert(pattern);
      }
    }

    Ok(())
  }

  /// Adds non-recursive OS watches for newly discovered context subdirectories
  /// without disturbing existing `NonRecursive` or `Recursive` watch patterns.
  pub fn watch_additional(&mut self, dirs: impl IntoIterator<Item = InternedPath>) {
    for raw_path in dirs {
      let path = normalize_dir_path(&raw_path);
      let pattern = WatchPattern {
        path: path.clone(),
        mode: notify::RecursiveMode::NonRecursive,
      };
      let recursive = WatchPattern {
        path,
        mode: notify::RecursiveMode::Recursive,
      };
      if self.watch_patterns.contains(&pattern) || self.watch_patterns.contains(&recursive) {
        continue;
      }
      let os_path = os_dir_path(&pattern.path);
      if let Some(watcher) = &mut self.inner
        && watcher.watch(os_path.as_std_path(), pattern.mode).is_ok()
      {
        #[cfg(target_os = "linux")]
        self.record_linux_inode(&pattern.path, &os_path);
        self.watch_patterns.insert(pattern);
      }
    }
  }

  pub fn close(&mut self) {
    // the trigger.tx is dropped in the FsWatcher
    std::mem::drop(self.inner.take());
  }
}

impl crate::scan::DirWatchHook for std::sync::Mutex<DiskWatcher> {
  fn watch_dirs(&self, dirs: &[InternedPath]) {
    if crate::USE_DIRECTORY_WATCHES {
      self
        .lock()
        .expect("lock disk watcher")
        .watch_additional(dirs.iter().cloned());
    }
  }
}

pub(crate) fn handle_event(event: Event, trigger: &trigger::Trigger) {
  tracing::debug!(
    target: "rspack_watcher::fs_event",
    kind = ?event.kind,
    paths = ?event.paths,
    "fs_event",
  );

  if event.need_rescan() {
    trigger.analyzer.invalidate_all();
  }
  if event.paths.is_empty() {
    return;
  }

  for (index, path) in event
    .paths
    .into_iter()
    .map(|p| InternedPath::from(p.assert_utf8()))
    .enumerate()
  {
    let kind = match event.kind {
      EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
        FsEventKind::Create
      }
      EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
        FsEventKind::Remove
      }
      EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
        if index == 0 {
          FsEventKind::Remove
        } else {
          FsEventKind::Create
        }
      }
      EventKind::Modify(
        ModifyKind::Data(_) | ModifyKind::Any | ModifyKind::Name(_) | ModifyKind::Metadata(_),
      ) => FsEventKind::Change,
      _ => return,
    };
    let appeared = kind == FsEventKind::Create
      || matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Any))
      );
    // Content writes cannot change which ancestor directory exists.
    // Invalidate before filtering so suppressed events still refresh watch coverage.
    if !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_))) {
      trigger.analyzer.invalidate_path(&path);
    }
    trigger.on_disk_event(&path, kind, appeared);
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use rspack_paths::{AssertUtf8, InternedPath};
  use tokio::sync::mpsc;

  use super::*;
  use crate::watcher_manager::WatcherManager;

  fn create_disk_watcher() -> DiskWatcher {
    let (tx, _rx) = mpsc::unbounded_channel();
    let manager = Arc::new(WatcherManager::default());
    let trigger = Arc::new(trigger::Trigger::new(manager, tx, None));
    DiskWatcher::new(false, None, trigger)
  }

  #[test]
  fn test_watch_removes_stale_patterns() {
    let temp_dir = tempfile::TempDir::new().unwrap();
    let base = temp_dir.path().canonicalize().unwrap().assert_utf8();

    let dir_a = base.join("a");
    let dir_b = base.join("b");
    let dir_c = base.join("c");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&dir_c).unwrap();

    let mut watcher = create_disk_watcher();

    // First watch: {A, B}
    watcher
      .watch(
        vec![
          WatchPattern {
            path: InternedPath::from(dir_a.clone()),
            mode: notify::RecursiveMode::NonRecursive,
          },
          WatchPattern {
            path: InternedPath::from(dir_b.clone()),
            mode: notify::RecursiveMode::NonRecursive,
          },
        ]
        .into_iter(),
      )
      .unwrap();
    assert_eq!(watcher.watch_patterns.len(), 2);

    // Second watch: {B, C} — A should be removed
    watcher
      .watch(
        vec![
          WatchPattern {
            path: InternedPath::from(dir_b.clone()),
            mode: notify::RecursiveMode::NonRecursive,
          },
          WatchPattern {
            path: InternedPath::from(dir_c.clone()),
            mode: notify::RecursiveMode::NonRecursive,
          },
        ]
        .into_iter(),
      )
      .unwrap();

    assert_eq!(watcher.watch_patterns.len(), 2);
    let paths: HashSet<_> = watcher
      .watch_patterns
      .iter()
      .map(|p| p.path.clone())
      .collect();
    assert!(paths.contains(&InternedPath::from(dir_b)));
    assert!(paths.contains(&InternedPath::from(dir_c)));
    assert!(!paths.contains(&InternedPath::from(dir_a)));
  }

  #[cfg(target_os = "linux")]
  #[test]
  fn test_watch_continues_after_unwatch_of_deleted_subdirectory() {
    let temp_dir = tempfile::TempDir::new().unwrap();
    let base = temp_dir.path().canonicalize().unwrap().assert_utf8();

    let dir = base.join("dir");
    let other = base.join("other");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&other).unwrap();

    let mut watcher = create_disk_watcher();
    watcher
      .watch(
        vec![WatchPattern {
          path: InternedPath::from(dir.clone()),
          mode: notify::RecursiveMode::Recursive,
        }]
        .into_iter(),
      )
      .unwrap();

    // Let the inotify backend add and then drop a watch for the subdirectory.
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    std::fs::remove_dir(&sub).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));

    // Unwatching `dir` can fail for the deleted subdirectory; `other` must still be watched.
    watcher
      .watch(
        vec![WatchPattern {
          path: InternedPath::from(other.clone()),
          mode: notify::RecursiveMode::NonRecursive,
        }]
        .into_iter(),
      )
      .unwrap();

    let paths: HashSet<_> = watcher
      .watch_patterns
      .iter()
      .map(|p| p.path.clone())
      .collect();
    assert_eq!(paths.len(), 1);
    assert!(paths.contains(&InternedPath::from(other)));
  }
}
