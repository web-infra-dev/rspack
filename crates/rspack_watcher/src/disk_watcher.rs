#[cfg(target_os = "linux")]
use std::{collections::BTreeMap, ops::Bound};
use std::{sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap};
#[cfg(target_os = "linux")]
use rspack_paths::{Utf8Path as Path, Utf8PathBuf as PathBuf};
#[cfg(target_os = "linux")]
use rspack_util::fx_hash::FxHashMap;
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{FsEventKind, WatchPattern, analyzer::Analyzer, trigger, watcher_manager::*};

#[cfg(target_os = "linux")]
struct InodeWatch {
  paths: usize,
  // notify delivers events on a shared descriptor using the last registered name.
  verified_path: Option<InternedPath>,
}

#[cfg(target_os = "linux")]
fn dir_identity(path: &Path) -> Option<(u64, u64)> {
  use std::os::unix::fs::MetadataExt;
  let meta = std::fs::metadata(path).ok()?;
  meta.is_dir().then(|| (meta.dev(), meta.ino()))
}

pub(crate) struct WatchUpdate {
  pub recheck: Vec<InternedPath>,
  pub vanished: InternedPathMap<notify::Error>,
}

fn is_missing_watch_root(error: &notify::Error, root: &rspack_paths::Utf8Path) -> bool {
  let missing = match &error.kind {
    notify::ErrorKind::PathNotFound => true,
    notify::ErrorKind::Io(e) => matches!(
      e.kind(),
      std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    ),
    _ => false,
  };
  missing && error.paths.iter().all(|path| path == root.as_std_path())
}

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
  watched_inodes: BTreeMap<PathBuf, (u64, u64)>,
  #[cfg(target_os = "linux")]
  inode_watches: FxHashMap<(u64, u64), InodeWatch>,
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
      watched_inodes: BTreeMap::new(),
      #[cfg(target_os = "linux")]
      inode_watches: FxHashMap::default(),
    }
  }

  #[cfg(target_os = "linux")]
  fn record_linux_inode(&mut self, path: &Path, before: Option<(u64, u64)>) -> bool {
    let Some(identity) = dir_identity(path) else {
      self.remove_linux_inode(path);
      return false;
    };
    let verified = before == Some(identity);
    if let Some(prev) = self.watched_inodes.insert(path.to_owned(), identity) {
      self.decrement_inode_count(prev);
    }
    let watch = self.inode_watches.entry(identity).or_insert(InodeWatch {
      paths: 0,
      verified_path: None,
    });
    watch.paths += 1;
    watch.verified_path = verified.then(|| InternedPath::from(path));
    verified
  }

  /// notify can revoke descendant watches on a move, even if the same inode
  /// subsequently comes back. Keep the inode for shared-descriptor accounting.
  #[cfg(target_os = "linux")]
  pub(crate) fn invalidate_parent_watches(&mut self, path: &Path) -> Vec<InternedPath> {
    self
      .watched_inodes
      .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
      .take_while(|(dir, _)| dir.starts_with(path))
      .filter_map(|(_, inode)| self.inode_watches.get_mut(inode)?.verified_path.take())
      .collect()
  }

  #[cfg(target_os = "linux")]
  fn decrement_inode_count(&mut self, inode: (u64, u64)) -> usize {
    if let Some(watch) = self.inode_watches.get_mut(&inode) {
      watch.verified_path = None;
      watch.paths -= 1;
      if watch.paths == 0 {
        self.inode_watches.remove(&inode);
        return 0;
      }
      return watch.paths;
    }
    0
  }

  #[cfg(target_os = "linux")]
  fn remove_linux_inode(&mut self, path: &Path) -> Option<(u64, u64)> {
    let inode = self.watched_inodes.remove(path)?;
    let remaining = self.decrement_inode_count(inode);
    (remaining > 0).then_some(inode)
  }

  #[cfg(target_os = "linux")]
  fn descendants_to_rearm(
    &self,
    stale_paths: &HashSet<InternedPath>,
    new_patterns: &HashSet<WatchPattern>,
  ) -> HashSet<InternedPath> {
    // notify removes descendant descriptors along with a recursive ancestor.
    let removed_roots: HashSet<_> = self
      .watch_patterns
      .iter()
      .filter(|p| p.mode == notify::RecursiveMode::Recursive && stale_paths.contains(&p.path))
      .map(|p| &p.path)
      .collect();
    if removed_roots.is_empty() {
      return HashSet::default();
    }
    new_patterns
      .iter()
      .filter(|p| {
        p.path
          .ancestors()
          .skip(1)
          .any(|dir| removed_roots.contains(&InternedPath::from(dir)))
      })
      .map(|p| p.path.clone())
      .collect()
  }

  /// Watches the given path with the specified recursive mode.
  pub fn watch(
    &mut self,
    patterns: impl Iterator<Item = WatchPattern>,
  ) -> rspack_error::Result<WatchUpdate> {
    let new_patterns: HashSet<WatchPattern> = patterns
      .map(|pattern| WatchPattern {
        path: normalize_dir_path(&pattern.path),
        mode: pattern.mode,
      })
      .collect();

    let new_paths = new_patterns.iter().map(|p| &p.path).collect::<HashSet<_>>();

    // Collect stale paths that are no longer needed, then unwatch and remove them.
    let stale_paths: HashSet<InternedPath> = self
      .watch_patterns
      .iter()
      .filter(|p| !new_paths.contains(&p.path))
      .map(|p| p.path.clone())
      .collect();

    #[cfg(target_os = "linux")]
    let recheck = self.descendants_to_rearm(&stale_paths, &new_patterns);
    #[cfg(not(target_os = "linux"))]
    let recheck = HashSet::<InternedPath>::default();

    #[cfg(target_os = "linux")]
    let mut invalidated_inodes = HashSet::default();
    #[cfg(target_os = "linux")]
    for path in &recheck {
      if let Some(inode) = self.watched_inodes.get(path.as_path())
        && let Some(watch) = self.inode_watches.get_mut(inode)
      {
        watch.verified_path = None;
        if watch.paths > 1 {
          invalidated_inodes.insert(*inode);
        }
      }
    }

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
            .get(p.path.as_path())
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

    let mut vanished = InternedPathMap::default();
    for pattern in new_patterns {
      if !recheck.contains(&pattern.path) && self.watch_patterns.contains(&pattern) {
        continue;
      }

      let os_path = os_dir_path(&pattern.path);
      #[cfg(target_os = "linux")]
      let before = dir_identity(&os_path);
      if let Some(watcher) = &mut self.inner
        && let Err(error) = watcher.watch(os_path.as_std_path(), pattern.mode)
      {
        if !is_missing_watch_root(&error, &os_path) {
          return Err(rspack_error::error!(error.to_string()));
        }
        for mode in [
          notify::RecursiveMode::Recursive,
          notify::RecursiveMode::NonRecursive,
        ] {
          self.watch_patterns.remove(&WatchPattern {
            path: pattern.path.clone(),
            mode,
          });
        }
        #[cfg(target_os = "linux")]
        self.remove_linux_inode(&os_path);
        vanished.insert(pattern.path, error);
        continue;
      }

      #[cfg(target_os = "linux")]
      self.record_linux_inode(&os_path, before);
      self.watch_patterns.insert(pattern);
    }

    Ok(WatchUpdate {
      recheck: recheck
        .into_iter()
        .filter(|dir| !vanished.contains_key(dir))
        .collect(),
      vanished,
    })
  }

  pub(crate) fn ensure_parent_watch(&mut self, dir: &InternedPath) -> bool {
    #[cfg(target_os = "linux")]
    if self.inner.is_some()
      && let Some(inode) = self.watched_inodes.get(dir.as_path())
      && self
        .inode_watches
        .get(inode)
        .and_then(|watch| watch.verified_path.as_ref())
        == Some(dir)
      && dir_identity(dir) == Some(*inode)
    {
      return true;
    }
    self.arm_for_handoff(dir)
  }

  /// Re-arm the path even when it is in the plan: after a move that cached
  /// entry can still describe the old directory at this name.
  pub(crate) fn arm_for_handoff(&mut self, dir: &InternedPath) -> bool {
    let path = os_dir_path(dir);
    let Ok(before) = std::fs::metadata(&*path) else {
      return false;
    };
    if !before.is_dir() {
      return false;
    }
    let Some(watcher) = self.inner.as_mut() else {
      return false;
    };
    let mut pattern = WatchPattern {
      path: dir.clone(),
      mode: notify::RecursiveMode::Recursive,
    };
    if !self.watch_patterns.contains(&pattern) {
      pattern.mode = notify::RecursiveMode::NonRecursive;
    }
    if let Err(error) = watcher.watch(path.as_std_path(), pattern.mode) {
      tracing::debug!(?dir, %error, "could not arm directory during handoff");
      return false;
    }
    #[cfg(target_os = "linux")]
    {
      use std::os::unix::fs::MetadataExt;
      if !self.record_linux_inode(&path, Some((before.dev(), before.ino()))) {
        return false;
      }
    }
    self.watch_patterns.insert(pattern);
    true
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
      #[cfg(target_os = "linux")]
      let before = dir_identity(&os_path);
      if let Some(watcher) = &mut self.inner
        && watcher.watch(os_path.as_std_path(), pattern.mode).is_ok()
      {
        #[cfg(target_os = "linux")]
        self.record_linux_inode(&os_path, before);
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
    trigger.on_rescan();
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
