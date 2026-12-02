#[cfg(feature = "testing")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{path::PathBuf, sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::InternedPath;
#[cfg(target_os = "linux")]
use rspack_util::fx_hash::FxHashMap;
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{FsEventKind, WatchPattern, analyzer::Analyzer, trigger, watcher_manager::*};

#[cfg(feature = "testing")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiskWatchMetrics {
  pub active_patterns: usize,
  pub watch_calls: usize,
  pub unwatch_calls: usize,
}

#[cfg(feature = "testing")]
#[derive(Default)]
pub(crate) struct DiskWatchCounters {
  active_patterns: AtomicUsize,
  watch_calls: AtomicUsize,
  unwatch_calls: AtomicUsize,
}

#[cfg(feature = "testing")]
impl DiskWatchCounters {
  pub(crate) fn snapshot(&self) -> DiskWatchMetrics {
    DiskWatchMetrics {
      active_patterns: self.active_patterns.load(Ordering::Relaxed),
      watch_calls: self.watch_calls.load(Ordering::Relaxed),
      unwatch_calls: self.unwatch_calls.load(Ordering::Relaxed),
    }
  }
}

/// `DiskWatcher` is responsible for managing the underlying file system watcher
/// and keeping track of the currently watched paths.
pub struct DiskWatcher {
  /// The actual file system watcher from the `notify` crate.
  inner: Option<RecommendedWatcher>,
  /// A set of pattern that are currently being watched.
  watch_patterns: HashSet<WatchPattern>,
  /// Component-normalized OS paths currently watched, to prevent duplicate watches
  /// when spellings differ only by redundant separators (`//`).
  watched_paths: HashSet<PathBuf>,
  /// On Linux, `inotify_add_watch` returns the same kernel watch descriptor for
  /// symlinks and their target directory. Tracking `(dev, ino)` lets `watch()`
  /// detect when unwatching a stale symlink invalidated a surviving directory's
  /// shared kernel descriptor so it is immediately re-watched.
  #[cfg(target_os = "linux")]
  watched_inodes: FxHashMap<InternedPath, (u64, u64)>,
  #[cfg(target_os = "linux")]
  inode_watch_counts: FxHashMap<(u64, u64), usize>,
  #[cfg(feature = "testing")]
  counters: Arc<DiskWatchCounters>,
}

impl DiskWatcher {
  /// Creates a new `DiskWatcher` with the given configuration and trigger.
  pub fn new(
    follow_symlinks: bool,
    poll_interval: Option<u32>,
    trigger: Arc<trigger::Trigger>,
  ) -> Self {
    let config = match poll_interval {
      Some(poll) => notify::Config::default()
        .with_follow_symlinks(follow_symlinks)
        .with_poll_interval(Duration::from_millis(u64::from(poll))),
      None => notify::Config::default().with_follow_symlinks(follow_symlinks),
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
      watched_paths: HashSet::default(),
      #[cfg(target_os = "linux")]
      watched_inodes: FxHashMap::default(),
      #[cfg(target_os = "linux")]
      inode_watch_counts: FxHashMap::default(),
      #[cfg(feature = "testing")]
      counters: Arc::new(DiskWatchCounters::default()),
    }
  }

  #[cfg(target_os = "linux")]
  fn record_linux_inode(&mut self, path: &InternedPath, os_path: &std::path::Path) {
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

  #[cfg(feature = "testing")]
  pub(crate) fn counters(&self) -> Arc<DiskWatchCounters> {
    Arc::clone(&self.counters)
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
      .map(|pattern| {
        let bytes = pattern.path.as_os_str().as_encoded_bytes();
        let path = if bytes.windows(2).any(|w| w == b"//") && bytes.last() != Some(&b'/') {
          pattern.path
        } else {
          normalize_dir_path(&pattern.path)
        };
        WatchPattern {
          path,
          mode: pattern.mode,
        }
      })
      .collect();

    // Collect paths whose old `(path, mode)` pattern is no longer in `new_patterns`
    // (removed or transitioning between NonRecursive and Recursive).
    let stale_paths: HashSet<InternedPath> = self
      .watch_patterns
      .iter()
      .filter(|p| !new_patterns.contains(*p))
      .map(|p| p.path.clone())
      .collect();

    #[cfg(target_os = "linux")]
    let mut invalidated_inodes: HashSet<(u64, u64)> = HashSet::default();

    for path in &stale_paths {
      // A failed unwatch must not stop the new patterns from being watched. For example, on
      // Linux `notify` can return `EINVAL` for a subdirectory that was deleted while its parent
      // was watched recursively (https://github.com/notify-rs/notify/issues/709).
      if let Some(watcher) = &mut self.inner {
        #[cfg(feature = "testing")]
        self.counters.unwatch_calls.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = watcher.unwatch(&os_dir_path(path))
          && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
        {
          tracing::warn!(
            target: "rspack_watcher::disk_watcher",
            path = ?path,
            "failed to unwatch stale path: {e:?}",
          );
        }
      }
      #[cfg(target_os = "linux")]
      if let Some(shared_inode) = self.remove_linux_inode(path) {
        invalidated_inodes.insert(shared_inode);
      }
    }

    self
      .watch_patterns
      .retain(|p| !stale_paths.contains(&p.path));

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
        let _ = self.remove_linux_inode(path);
      }
      self
        .watch_patterns
        .retain(|p| !rewatch_paths.contains(&p.path));
    }

    if !stale_paths.is_empty() {
      self.watched_paths = self
        .watch_patterns
        .iter()
        .map(|p| p.path.as_path().to_path_buf())
        .collect();
    }

    for pattern in new_patterns {
      if self.watch_patterns.contains(&pattern) {
        continue;
      }

      let os_path = os_dir_path(&pattern.path);
      if let Some(watcher) = &mut self.inner {
        if let Err(e) = watcher.watch(&os_path, pattern.mode) {
          if is_path_not_found(&e) {
            tracing::debug!(
              target: "rspack_watcher::disk_watcher",
              path = ?pattern.path,
              "skipping missing path during watch: {e:?}",
            );
            continue;
          }
          return Err(rspack_error::error!(e.to_string()));
        }
        #[cfg(feature = "testing")]
        self.counters.watch_calls.fetch_add(1, Ordering::Relaxed);
      }

      #[cfg(target_os = "linux")]
      self.record_linux_inode(&pattern.path, &os_path);
      self
        .watched_paths
        .insert(pattern.path.as_path().to_path_buf());
      self.watch_patterns.insert(pattern);
    }

    #[cfg(feature = "testing")]
    self
      .counters
      .active_patterns
      .store(self.watch_patterns.len(), Ordering::Relaxed);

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
        path: path.clone(),
        mode: notify::RecursiveMode::Recursive,
      };
      if self.watch_patterns.contains(&pattern)
        || self.watch_patterns.contains(&recursive)
        || self.watched_paths.contains(path.as_path())
      {
        continue;
      }
      let os_path = os_dir_path(&pattern.path);
      if let Some(watcher) = &mut self.inner {
        #[cfg(feature = "testing")]
        self.counters.watch_calls.fetch_add(1, Ordering::Relaxed);
        if watcher.watch(&os_path, pattern.mode).is_ok() {
          #[cfg(target_os = "linux")]
          self.record_linux_inode(&pattern.path, &os_path);
          self.watched_paths.insert(path.as_path().to_path_buf());
          self.watch_patterns.insert(pattern);
        }
      }
    }
    #[cfg(feature = "testing")]
    self
      .counters
      .active_patterns
      .store(self.watch_patterns.len(), Ordering::Relaxed);
  }

  pub fn close(&mut self) {
    // the trigger.tx is dropped in the FsWatcher
    std::mem::drop(self.inner.take());
  }
}

fn is_path_not_found(err: &notify::Error) -> bool {
  matches!(err.kind, notify::ErrorKind::PathNotFound)
    || matches!(
      &err.kind,
      notify::ErrorKind::Io(io_err) if io_err.kind() == std::io::ErrorKind::NotFound
    )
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

  for (index, path) in event.paths.into_iter().map(InternedPath::from).enumerate() {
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

  use rspack_paths::InternedPath;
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
    let base = temp_dir.path().canonicalize().unwrap();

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
    let base = temp_dir.path().canonicalize().unwrap();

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
