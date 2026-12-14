use std::{sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, Utf8Path as Path};
#[cfg(target_os = "linux")]
use rspack_util::fx_hash::FxHashMap;
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{FsEventKind, WatchPattern, analyzer::Analyzer, trigger, watcher_manager::*};

#[cfg(feature = "testing")]
type BeforeWatchDirHook = Box<dyn FnMut(&InternedPath) + Send>;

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
  #[cfg(feature = "testing")]
  before_watch_dir_hook: Option<BeforeWatchDirHook>,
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
      #[cfg(feature = "testing")]
      before_watch_dir_hook: None,
    }
  }

  #[cfg(feature = "testing")]
  pub(crate) fn set_before_watch_dir_hook(&mut self, hook: BeforeWatchDirHook) {
    self.before_watch_dir_hook = Some(hook);
  }

  fn insert_watch_pattern(&mut self, pattern: WatchPattern) {
    #[cfg(target_os = "linux")]
    {
      let os_path = os_dir_path(&pattern.path);
      self.record_linux_inode(&pattern.path, &os_path);
    }
    self.watch_patterns.insert(pattern);
  }

  fn remove_path_patterns(&mut self, path: &InternedPath) -> Option<(u64, u64)> {
    for mode in [
      notify::RecursiveMode::NonRecursive,
      notify::RecursiveMode::Recursive,
    ] {
      self.watch_patterns.remove(&WatchPattern {
        path: path.clone(),
        mode,
      });
    }

    #[cfg(target_os = "linux")]
    {
      self.remove_linux_inode(path)
    }

    #[cfg(not(target_os = "linux"))]
    {
      None
    }
  }

  fn is_path_watched(&self, norm: &InternedPath) -> bool {
    self.watch_patterns.contains(&WatchPattern {
      path: norm.clone(),
      mode: notify::RecursiveMode::NonRecursive,
    }) || self.watch_patterns.contains(&WatchPattern {
      path: norm.clone(),
      mode: notify::RecursiveMode::Recursive,
    })
  }

  #[cfg(target_os = "linux")]
  fn rewatch_invalidated_inodes(&mut self, invalidated_inodes: &HashSet<(u64, u64)>) {
    let affected: Vec<WatchPattern> = self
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
    for affected_pattern in affected {
      let _ = self.remove_path_patterns(&affected_pattern.path);
      let affected_os = os_dir_path(&affected_pattern.path);
      if let Some(watcher) = &mut self.inner
        && watcher
          .watch(affected_os.as_std_path(), affected_pattern.mode)
          .is_ok()
      {
        self.insert_watch_pattern(affected_pattern);
      }
    }
  }

  /// Evicts `removed` and any watched descendants from the local watch cache
  /// when `removed` itself is watched, matching Linux `notify`'s
  /// `remove_watch(path, true)` behavior on `DELETE` / `MOVED_FROM` (and
  /// cleaning up `MOVE_SELF` when the parent directory is unwatched).
  ///
  /// When `removed` is not itself watched (e.g. moving an unwatched symlink
  /// ancestor whose real target subdirectory is watched), `notify` does not
  /// drop descendant watches, so we must not revoke them either.
  #[cfg(target_os = "linux")]
  pub(crate) fn evict_removed_subtree(&mut self, removed: &InternedPath) {
    let removed = normalize_dir_path(removed);
    if !self.is_path_watched(&removed) {
      return;
    }

    let evicted_paths: HashSet<InternedPath> = self
      .watch_patterns
      .iter()
      .filter(|p| p.path == removed || p.path.starts_with(&removed))
      .map(|p| p.path.clone())
      .collect();
    if evicted_paths.is_empty() {
      return;
    }

    let mut invalidated_inodes: HashSet<(u64, u64)> = HashSet::default();
    for path in &evicted_paths {
      if let Some(watcher) = &mut self.inner {
        let _ = watcher.unwatch(os_dir_path(path).as_std_path());
      }
      if let Some(shared_inode) = self.remove_path_patterns(path) {
        invalidated_inodes.insert(shared_inode);
      }
    }

    if !invalidated_inodes.is_empty() {
      self.rewatch_invalidated_inodes(&invalidated_inodes);
    }
  }

  #[cfg(not(target_os = "linux"))]
  pub(crate) fn evict_removed_subtree(&mut self, _removed: &InternedPath) {}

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
  fn is_stale_linux_inode(&self, path: &InternedPath, os_path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(&recorded) = self.watched_inodes.get(path) else {
      return false;
    };
    std::fs::metadata(os_path)
      .ok()
      .is_some_and(|meta| (meta.dev(), meta.ino()) != recorded)
  }

  #[cfg(not(target_os = "linux"))]
  fn is_stale_linux_inode(&self, _path: &InternedPath, _os_path: &Path) -> bool {
    false
  }

  #[cfg(target_os = "linux")]
  fn remove_linux_inode(&mut self, path: &InternedPath) -> Option<(u64, u64)> {
    let inode = self.watched_inodes.remove(path)?;
    let remaining = self.decrement_inode_count(inode);
    (remaining > 0).then_some(inode)
  }

  /// Returns paths currently tracked in `watch_patterns` that no longer resolve
  /// to a directory on disk (e.g. an unwatched symlink ancestor was retargeted
  /// to a location where the watched subdirectory does not exist).
  pub(crate) fn vanished_watched_paths(&self) -> Vec<InternedPath> {
    self
      .watch_patterns
      .iter()
      .filter(|pattern| !os_dir_path(&pattern.path).is_dir())
      .map(|pattern| pattern.path.clone())
      .collect()
  }

  /// Watches the given path with the specified recursive mode.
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

    // Collect stale paths that are no longer needed or whose Linux inode changed,
    // then unwatch and remove them first so shared-inode siblings are re-watched.
    let stale_paths: HashSet<InternedPath> = self
      .watch_patterns
      .iter()
      .filter(|p| {
        !new_paths.contains(&p.path) || self.is_stale_linux_inode(&p.path, &os_dir_path(&p.path))
      })
      .map(|p| p.path.clone())
      .collect();

    #[cfg(target_os = "linux")]
    let mut invalidated_inodes: HashSet<(u64, u64)> = HashSet::default();

    for path in &stale_paths {
      // A failed unwatch must not stop the new patterns from being watched. For example, on
      // Linux `notify` can return `EINVAL` for a subdirectory that was deleted while its parent
      // was watched recursively (https://github.com/notify-rs/notify/issues/709).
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
      if let Some(shared_inode) = self.remove_path_patterns(path) {
        #[cfg(target_os = "linux")]
        invalidated_inodes.insert(shared_inode);
        #[cfg(not(target_os = "linux"))]
        let _ = shared_inode;
      }
    }

    #[cfg(target_os = "linux")]
    if !invalidated_inodes.is_empty() {
      let rewatch_paths: HashSet<InternedPath> = self
        .watch_patterns
        .iter()
        .filter(|p| {
          self
            .watched_inodes
            .get(&p.path)
            .is_some_and(|inode| invalidated_inodes.contains(inode))
        })
        .map(|p| p.path.clone())
        .collect();
      for path in &rewatch_paths {
        let _ = self.remove_path_patterns(path);
      }
    }

    for pattern in new_patterns {
      if self.watch_patterns.contains(&pattern) {
        continue;
      }

      let os_path = os_dir_path(&pattern.path);
      if let Some(watcher) = &mut self.inner {
        watcher
          .watch(os_path.as_std_path(), pattern.mode)
          .map_err(|e| rspack_error::error!(e.to_string()))?;
      }

      self.insert_watch_pattern(pattern);
    }

    Ok(())
  }

  /// Adds a non-recursive OS watch for a single directory without disturbing
  /// existing `NonRecursive` or `Recursive` watch patterns. Returns `true` iff
  /// `raw_path` is an existing directory and its OS watch is active.
  pub fn watch_additional_one(&mut self, raw_path: &InternedPath) -> bool {
    let path = normalize_dir_path(raw_path);
    #[cfg(feature = "testing")]
    if let Some(hook) = self.before_watch_dir_hook.as_mut() {
      hook(&path);
    }
    let os_path = os_dir_path(&path);
    if !os_path.is_dir() {
      return false;
    }
    let stale_inode = self.is_stale_linux_inode(&path, &os_path);

    let pattern = WatchPattern {
      path: path.clone(),
      mode: notify::RecursiveMode::NonRecursive,
    };
    let recursive = WatchPattern {
      path: path.clone(),
      mode: notify::RecursiveMode::Recursive,
    };
    if !stale_inode
      && (self.watch_patterns.contains(&pattern) || self.watch_patterns.contains(&recursive))
    {
      return true;
    }
    if stale_inode {
      if let Some(watcher) = &mut self.inner {
        let _ = watcher.unwatch(os_path.as_std_path());
      }
      if let Some(shared_inode) = self.remove_path_patterns(&path) {
        #[cfg(target_os = "linux")]
        {
          let mut invalidated = HashSet::default();
          invalidated.insert(shared_inode);
          self.rewatch_invalidated_inodes(&invalidated);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = shared_inode;
      }
    }
    if let Some(watcher) = &mut self.inner {
      if watcher.watch(os_path.as_std_path(), pattern.mode).is_ok() {
        self.insert_watch_pattern(pattern);
        true
      } else {
        false
      }
    } else {
      false
    }
  }

  /// Adds non-recursive OS watches for newly discovered context subdirectories
  /// without disturbing existing `NonRecursive` or `Recursive` watch patterns.
  pub fn watch_additional(&mut self, dirs: impl IntoIterator<Item = InternedPath>) {
    for raw_path in dirs {
      self.watch_additional_one(&raw_path);
    }
  }

  /// Unwatches directories that lost their last owner (e.g. parent-delegation
  /// carriers detached after their child directory armed its own watch),
  /// re-arming any surviving sibling sharing the same Linux inode.
  pub fn unwatch_paths(&mut self, dirs: &[InternedPath]) {
    if dirs.is_empty() {
      return;
    }
    #[cfg(target_os = "linux")]
    let mut invalidated_inodes: HashSet<(u64, u64)> = HashSet::default();

    for raw_path in dirs {
      let path = normalize_dir_path(raw_path);
      if !self.is_path_watched(&path) {
        continue;
      }
      if let Some(watcher) = &mut self.inner {
        let _ = watcher.unwatch(os_dir_path(&path).as_std_path());
      }
      if let Some(shared_inode) = self.remove_path_patterns(&path) {
        #[cfg(target_os = "linux")]
        invalidated_inodes.insert(shared_inode);
        #[cfg(not(target_os = "linux"))]
        let _ = shared_inode;
      }
    }

    #[cfg(target_os = "linux")]
    if !invalidated_inodes.is_empty() {
      self.rewatch_invalidated_inodes(&invalidated_inodes);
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

  fn watch_dir(&self, dir: &InternedPath) -> bool {
    if crate::USE_DIRECTORY_WATCHES {
      self
        .lock()
        .expect("lock disk watcher")
        .watch_additional_one(dir)
    } else {
      os_dir_path(dir).is_dir()
    }
  }

  fn unwatch_dirs(&self, dirs: &[InternedPath]) {
    if crate::USE_DIRECTORY_WATCHES && !dirs.is_empty() {
      self.lock().expect("lock disk watcher").unwatch_paths(dirs);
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
