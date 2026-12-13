use std::{sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap, Utf8Path};
#[cfg(test)]
use rspack_util::fx_hash::FxHashSet as HashSet;
#[cfg(target_os = "linux")]
use rspack_util::fx_hash::{FxHashMap, FxHashSet};

use crate::{FsEventKind, WatchPattern, analyzer::Analyzer, trigger, watcher_manager::*};

#[derive(Default)]
struct WatchPatternMap {
  entries: InternedPathMap<RecursiveMode>,
}

impl WatchPatternMap {
  fn get(&self, path: &InternedPath) -> Option<RecursiveMode> {
    self.entries.get(path).copied()
  }

  fn insert(&mut self, path: InternedPath, mode: RecursiveMode) {
    self.entries.insert(path, mode);
  }

  fn remove(&mut self, path: &InternedPath) -> Option<RecursiveMode> {
    self.entries.remove(path)
  }

  fn is_covered_by_recursive(&self, norm: &InternedPath) -> bool {
    self
      .entries
      .iter()
      .any(|(existing, mode)| *mode == RecursiveMode::Recursive && norm.starts_with(existing))
  }

  #[cfg(test)]
  fn len(&self) -> usize {
    self.entries.len()
  }

  #[cfg(test)]
  fn iter(&self) -> impl Iterator<Item = WatchPatternRef<'_>> {
    self.entries.keys().map(|path| WatchPatternRef { path })
  }
}

#[cfg(test)]
struct WatchPatternRef<'a> {
  path: &'a InternedPath,
}

/// On Linux, `inotify_add_watch` returns the same kernel watch descriptor for
/// symlinks and their target directory. Tracking `(dev, ino)` lets `watch()`
/// detect when unwatching a stale symlink invalidated a surviving directory's
/// shared kernel descriptor so it is immediately re-watched.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct LinuxInodeTracker {
  watched_inodes: FxHashMap<InternedPath, (u64, u64)>,
  inode_watch_counts: FxHashMap<(u64, u64), usize>,
}

#[cfg(target_os = "linux")]
impl LinuxInodeTracker {
  fn is_stale(&self, path: &InternedPath, os_path: &Utf8Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(&recorded) = self.watched_inodes.get(path) else {
      return false;
    };
    std::fs::metadata(os_path)
      .ok()
      .is_some_and(|meta| (meta.dev(), meta.ino()) != recorded)
  }

  fn record(&mut self, path: &InternedPath, os_path: &Utf8Path) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(meta) = std::fs::metadata(os_path) {
      let inode = (meta.dev(), meta.ino());
      if let Some(prev) = self.watched_inodes.insert(path.clone(), inode) {
        self.decrement(prev);
      }
      *self.inode_watch_counts.entry(inode).or_default() += 1;
    }
  }

  fn decrement(&mut self, inode: (u64, u64)) -> usize {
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

  fn remove(&mut self, path: &InternedPath) -> Option<(u64, u64)> {
    let inode = self.watched_inodes.remove(path)?;
    let remaining = self.decrement(inode);
    (remaining > 0).then_some(inode)
  }

  fn drain_invalidated(
    &mut self,
    invalidated: &FxHashSet<(u64, u64)>,
    patterns: &mut WatchPatternMap,
  ) -> Vec<(InternedPath, RecursiveMode)> {
    if invalidated.is_empty() {
      return Vec::new();
    }
    let affected: Vec<(InternedPath, RecursiveMode)> = patterns
      .entries
      .iter()
      .filter(|(path, _)| {
        self
          .watched_inodes
          .get(*path)
          .is_some_and(|inode| invalidated.contains(inode))
      })
      .map(|(path, &mode)| (path.clone(), mode))
      .collect();
    for (path, _) in &affected {
      let _ = self.remove(path);
      patterns.remove(path);
    }
    affected
  }
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct LinuxInodeTracker;

#[cfg(not(target_os = "linux"))]
impl LinuxInodeTracker {
  fn is_stale(&self, _path: &InternedPath, _os_path: &Utf8Path) -> bool {
    false
  }

  fn record(&mut self, _path: &InternedPath, _os_path: &Utf8Path) {}

  fn remove(&mut self, _path: &InternedPath) -> Option<(u64, u64)> {
    None
  }
}

/// `DiskWatcher` is responsible for managing the underlying file system watcher
/// and keeping track of the currently watched paths.
pub struct DiskWatcher {
  /// The actual file system watcher from the `notify` crate.
  inner: Option<RecommendedWatcher>,
  /// Currently watched directory paths mapped to their single active `RecursiveMode`.
  watch_patterns: WatchPatternMap,
  inodes: LinuxInodeTracker,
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
      watch_patterns: WatchPatternMap::default(),
      inodes: LinuxInodeTracker::default(),
    }
  }

  fn unwatch_path(&mut self, path: &InternedPath) -> Option<(u64, u64)> {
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
    self.watch_patterns.remove(path);
    self.inodes.remove(path)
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
    let mut new_patterns = InternedPathMap::default();
    for pattern in patterns {
      let path = normalize_dir_path(&pattern.path);
      new_patterns
        .entry(path)
        .and_modify(|existing| {
          if pattern.mode == RecursiveMode::Recursive {
            *existing = RecursiveMode::Recursive;
          }
        })
        .or_insert(pattern.mode);
    }

    // Keep entries under a retained `Recursive` ancestor in `Recursive` mode:
    // on Linux, overwriting a descendant entry to `NonRecursive` clears
    // `notify`'s `is_recursive` flag on that directory and stops new
    // subdirectories created inside it from being auto-watched for the
    // surviving recursive ancestor.
    let recursive_roots: Vec<InternedPath> = new_patterns
      .iter()
      .filter(|(_, mode)| **mode == RecursiveMode::Recursive)
      .map(|(path, _)| path.clone())
      .collect();
    if !recursive_roots.is_empty() {
      for (path, mode) in &mut new_patterns {
        if *mode == RecursiveMode::NonRecursive
          && recursive_roots
            .iter()
            .any(|root| path != root && path.starts_with(root))
        {
          *mode = RecursiveMode::Recursive;
        }
      }
    }

    // Collect paths that are no longer needed or whose underlying inode changed,
    // then unwatch them first so shared-inode siblings and recursive descendants
    // invalidated on Linux are evicted before the watch pass re-establishes them.
    // Mode transitions (NonRecursive <-> Recursive) must NOT unwatch first:
    // on Linux, `notify::unwatch` on a Recursive watch destroys descendant
    // inotify descriptors (breaking explicit child watches and retained
    // recursive ancestors), and unwatching before a failing upgrade/downgrade
    // (e.g. EACCES) discards the previously working watch.
    let stale_paths: Vec<(InternedPath, RecursiveMode)> = self
      .watch_patterns
      .entries
      .iter()
      .filter(|(path, _)| {
        !new_patterns.contains_key(*path) || self.inodes.is_stale(path, &os_dir_path(path))
      })
      .map(|(path, &mode)| (path.clone(), mode))
      .collect();

    #[cfg(target_os = "linux")]
    let mut invalidated_inodes: FxHashSet<(u64, u64)> = FxHashSet::default();
    #[cfg(target_os = "linux")]
    let mut unwatched_recursive: Vec<InternedPath> = Vec::new();

    for (path, old_mode) in &stale_paths {
      let shared_inode = self.unwatch_path(path);
      #[cfg(target_os = "linux")]
      {
        if let Some(inode) = shared_inode {
          invalidated_inodes.insert(inode);
        }
        if *old_mode == RecursiveMode::Recursive {
          unwatched_recursive.push(path.clone());
        }
      }
      #[cfg(not(target_os = "linux"))]
      let _ = (shared_inode, old_mode);
    }

    #[cfg(target_os = "linux")]
    {
      let _ = self
        .inodes
        .drain_invalidated(&invalidated_inodes, &mut self.watch_patterns);
      if !unwatched_recursive.is_empty() {
        // Removing a Recursive watch on Linux clears kernel inotify descriptors
        // for all descendants; evict surviving descendants and recursive
        // ancestors so `new_patterns` immediately re-establishes them.
        let affected: Vec<InternedPath> = self
          .watch_patterns
          .entries
          .iter()
          .filter(|(existing, mode)| {
            unwatched_recursive.iter().any(|removed| {
              existing.starts_with(removed)
                || (**mode == RecursiveMode::Recursive && removed.starts_with(existing))
            })
          })
          .map(|(path, _)| path.clone())
          .collect();
        for path in affected {
          let _ = self.inodes.remove(&path);
          self.watch_patterns.remove(&path);
        }
      }
    }

    for (path, mode) in new_patterns {
      if self.watch_patterns.get(&path) == Some(mode) {
        continue;
      }

      let os_path = os_dir_path(&path);
      if let Some(watcher) = &mut self.inner {
        watcher
          .watch(os_path.as_std_path(), mode)
          .map_err(|e| rspack_error::error!(e.to_string()))?;
      }

      self.inodes.record(&path, &os_path);
      self.watch_patterns.insert(path, mode);
    }

    Ok(())
  }

  /// Adds non-recursive OS watches for newly discovered context subdirectories
  /// without disturbing existing `NonRecursive` or `Recursive` watch patterns.
  pub fn watch_additional(&mut self, dirs: &[InternedPath]) {
    for dir in dirs {
      self.watch_additional_one(dir, RecursiveMode::NonRecursive);
    }
  }

  fn watch_additional_one(&mut self, raw_path: &InternedPath, mode: RecursiveMode) {
    let path = normalize_dir_path(raw_path);
    if !crate::USE_DIRECTORY_WATCHES && self.watch_patterns.is_covered_by_recursive(&path) {
      return;
    }
    let mode = if mode == RecursiveMode::NonRecursive
      && self.watch_patterns.is_covered_by_recursive(&path)
    {
      RecursiveMode::Recursive
    } else {
      mode
    };
    let os_path = os_dir_path(&path);
    let stale_inode = self.inodes.is_stale(&path, &os_path);
    let effective_mode = match self.watch_patterns.get(&path) {
      Some(RecursiveMode::Recursive) if !stale_inode => return,
      Some(existing) if existing == mode && !stale_inode => return,
      Some(existing) => {
        if stale_inode {
          let shared_inode = self.unwatch_path(&path);
          #[cfg(target_os = "linux")]
          if let Some(inode) = shared_inode {
            let mut invalidated = FxHashSet::default();
            invalidated.insert(inode);
            let affected = self
              .inodes
              .drain_invalidated(&invalidated, &mut self.watch_patterns);
            for (rewatch_path, rewatch_mode) in affected {
              let rewatch_os = os_dir_path(&rewatch_path);
              if let Some(watcher) = &mut self.inner
                && watcher
                  .watch(rewatch_os.as_std_path(), rewatch_mode)
                  .is_ok()
              {
                self.inodes.record(&rewatch_path, &rewatch_os);
                self.watch_patterns.insert(rewatch_path, rewatch_mode);
              }
            }
          }
          #[cfg(not(target_os = "linux"))]
          let _ = shared_inode;
        }
        if existing == RecursiveMode::Recursive {
          RecursiveMode::Recursive
        } else {
          mode
        }
      }
      None => mode,
    };

    if let Some(watcher) = &mut self.inner
      && watcher.watch(os_path.as_std_path(), effective_mode).is_ok()
    {
      self.inodes.record(&path, &os_path);
      self.watch_patterns.insert(path, effective_mode);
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
        .watch_additional(dirs);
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
