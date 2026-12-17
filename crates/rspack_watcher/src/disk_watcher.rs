use std::{sync::Arc, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, WatchPathConfig, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{
  AssertUtf8, InternedPath, InternedPathIndexSet, InternedPathMap, InternedPathSet, Utf8Path,
};
#[cfg(test)]
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{
  FsEventKind, WatchPattern, analyzer::Analyzer, directory_links::DirectoryLinkIndex, trigger,
  watcher_manager::*,
};

const DIRECTORY_LINK_WATCH: u64 = 1;

#[derive(PartialEq, Eq)]
enum WatchState {
  Active(RecursiveMode),
  // A temporary parent can be replaced without a logical directory removal event.
  TemporaryParent,
  Stale(RecursiveMode),
  // A failed replacement may leave the old watch active or remove it. Keep the
  // path for cleanup, but retry any requested mode on the next watch cycle.
  Failed,
}

/// `DiskWatcher` is responsible for managing the underlying file system watcher
/// and keeping track of the currently watched paths.
pub struct DiskWatcher {
  /// The actual file system watcher from the `notify` crate.
  inner: Option<RecommendedWatcher>,
  directory_links: Option<Box<DirectoryLinkWatches>>,
  watch_patterns: InternedPathMap<WatchState>,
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
        .with_follow_symlinks(false)
        .with_poll_interval(Duration::from_millis(u64::from(poll))),
      None => notify::Config::default().with_follow_symlinks(false),
    };

    let directory_links = (follow_symlinks && crate::SEPARATE_LINK_WATCHES).then(|| {
      Box::new(DirectoryLinkWatches {
        trigger: Arc::clone(&trigger),
        config: config.clone(),
        watcher: None,
        roots: Default::default(),
      })
    });
    DiskWatcher {
      inner: Some(Self::create_watcher(config, trigger).expect("Failed to create disk watcher")),
      directory_links,
      watch_patterns: InternedPathMap::default(),
    }
  }

  fn create_watcher(
    config: notify::Config,
    trigger: Arc<trigger::Trigger>,
  ) -> notify::Result<RecommendedWatcher> {
    RecommendedWatcher::new(
      move |result: notify::Result<Event>| match result {
        Ok(event) => handle_event(event, &trigger),

        Err(e) => {
          tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {e:?}");
          eprintln!("Error in file watcher: {e:?}",);
        }
      },
      config,
    )
  }

  pub(crate) fn sync_directory_links(&mut self, links: &DirectoryLinkIndex) {
    if let Some(watches) = &mut self.directory_links {
      watches.sync(links.roots());
    }
  }

  pub fn watch(
    &mut self,
    patterns: impl Iterator<Item = WatchPattern>,
  ) -> rspack_error::Result<()> {
    self.watch_with_external(patterns, InternedPathSet::default())
  }

  pub fn watch_with_external(
    &mut self,
    patterns: impl Iterator<Item = WatchPattern>,
    external: InternedPathSet,
  ) -> rspack_error::Result<()> {
    let Some(watcher) = &mut self.inner else {
      return Ok(());
    };
    let mut desired =
      InternedPathMap::with_capacity_and_hasher(patterns.size_hint().0, Default::default());
    for WatchPattern { path, mode } in patterns {
      let path = normalize_dir_path(&path);
      if mode == RecursiveMode::Recursive {
        desired.insert(path, mode);
      } else {
        desired.entry(path).or_insert(mode);
      }
    }

    // notify 9 replaces the mode when watching the same path again.
    let mut install = |path: &InternedPath, mode| {
      if self.watch_patterns.get(path) == Some(&WatchState::Active(mode)) {
        return Ok(());
      }
      let result = watch_primary(watcher, self.directory_links.as_deref_mut(), path, mode);
      let state = match result {
        Ok(()) => WatchState::Active(mode),
        Err(_) => WatchState::Failed,
      };
      self.watch_patterns.insert(path.clone(), state);
      result
    };
    for (path, &mode) in &desired {
      install(path, mode).map_err(|e| rspack_error::error!(e.to_string()))?;
    }

    // Retry supplemental watches without blocking unrelated subscriptions.
    for path in &external {
      if !desired.contains_key(path)
        && let Err(error) = install(path, RecursiveMode::NonRecursive)
      {
        tracing::warn!(target: "rspack_watcher::disk_watcher", ?path, %error, "failed to watch context link target directory");
      }
    }

    // Keep the previous root until the replacement can deliver events.
    self.watch_patterns.retain(|path, state| {
      if desired.contains_key(path) || external.contains(path) {
        return true;
      }
      // FSEvents canonicalizes unwatch paths again. If a removed directory
      // now links to a live root, defer cleanup until the paths diverge.
      if cfg!(target_os = "macos")
        && matches!(state, WatchState::Stale(_))
        && let Ok(real) = path.canonicalize_utf8()
      {
        let real = InternedPath::from(real);
        if desired.contains_key(&real) || external.contains(&real) {
          return true;
        }
      }
      if let Err(e) = watcher.unwatch(os_dir_path(path).as_std_path())
        && !matches!(e.kind, notify::ErrorKind::WatchNotFound)
      {
        tracing::warn!(
          target: "rspack_watcher::disk_watcher",
          path = ?path,
          "failed to unwatch stale path: {e:?}",
        );
      }
      false
    });

    Ok(())
  }

  pub(crate) fn invalidate_removed_directory(&mut self, dir: &InternedPath, parent: &InternedPath) {
    if !self.watch_patterns.contains_key(dir) {
      return;
    }
    let previous = self.watch_patterns.get(parent);
    let temporary = matches!(previous, None | Some(WatchState::TemporaryParent));
    self.watch_additional([parent.clone()]);
    if temporary && let Some(state) = self.watch_patterns.get_mut(parent) {
      *state = WatchState::TemporaryParent;
    }
    // A recreated subtree can reuse every pathname but none of its old watches.
    for (path, state) in &mut self.watch_patterns {
      if let WatchState::Active(mode) = *state
        && path.starts_with(dir)
      {
        *state = WatchState::Stale(mode);
      }
    }
  }

  /// Add newly discovered directories without downgrading recursive watches.
  pub fn watch_additional(&mut self, dirs: impl IntoIterator<Item = InternedPath>) {
    let Some(watcher) = &mut self.inner else {
      return;
    };
    for dir in dirs {
      let path = normalize_dir_path(&dir);
      let mode = match self.watch_patterns.get(&path) {
        Some(WatchState::Stale(mode)) => *mode,
        None | Some(WatchState::TemporaryParent) => RecursiveMode::NonRecursive,
        Some(WatchState::Active(_) | WatchState::Failed) => continue,
      };
      // A directory can disappear again before registration. Leave stale
      // watches retryable with their original mode on the next discovery.
      if watch_primary(watcher, self.directory_links.as_deref_mut(), &path, mode).is_ok() {
        self.watch_patterns.insert(path, WatchState::Active(mode));
      }
    }
  }

  pub fn close(&mut self) {
    // the trigger.tx is dropped in the FsWatcher
    self.directory_links = None;
    std::mem::drop(self.inner.take());
  }
}

// notify shares the FSEvents limit across streams. A supplementary directory
// link must not prevent a primary watch or a file link from being installed.
fn watch_primary(
  watcher: &mut RecommendedWatcher,
  links: Option<&mut DirectoryLinkWatches>,
  path: &InternedPath,
  mode: RecursiveMode,
) -> notify::Result<()> {
  let path = os_dir_path(path);
  let mut result = watcher.watch(path.as_std_path(), mode);
  if let Some(links) = links {
    while let Err(error) = &result
      && matches!(error.kind, notify::ErrorKind::MaxFilesWatch)
      && links.defer_last()?
    {
      result = watcher.watch(path.as_std_path(), mode);
    }
  }
  result
}

// Keep the physical roots separate from primary watches. FSEvents merges
// registrations by canonical path, even when they have different modes.
struct DirectoryLinkWatches {
  trigger: Arc<trigger::Trigger>,
  config: notify::Config,
  watcher: Option<RecommendedWatcher>,
  roots: InternedPathIndexSet,
}

impl DirectoryLinkWatches {
  fn defer_last(&mut self) -> notify::Result<bool> {
    let (Some(watcher), Some(root)) = (&mut self.watcher, self.roots.last()) else {
      return Ok(false);
    };
    watcher.unwatch(os_dir_path(root).as_std_path())?;
    tracing::warn!(
      ?root,
      "deferring directory link root at the system watch limit"
    );
    self.roots.pop();
    Ok(true)
  }

  fn sync(&mut self, desired: InternedPathSet) {
    if desired.is_empty() {
      self.watcher = None;
      self.roots.clear();
      return;
    }
    let watcher = match &mut self.watcher {
      Some(watcher) => watcher,
      slot @ None => {
        match DiskWatcher::create_watcher(self.config.clone(), Arc::clone(&self.trigger)) {
          Ok(watcher) => slot.insert(watcher),
          Err(error) => {
            tracing::warn!(%error, "failed to create directory link watcher");
            return;
          }
        }
      }
    };
    for root in &desired {
      if self.roots.contains(root) {
        continue;
      }
      let config =
        WatchPathConfig::new(RecursiveMode::Recursive).with_user_data(DIRECTORY_LINK_WATCH);
      if let Err(error) = watcher.watch_with(os_dir_path(root).as_std_path(), config) {
        tracing::warn!(?root, %error, "failed to watch directory link root");
        return;
      }
      self.roots.insert(root.clone());
    }
    self.roots.retain(|root| {
      if desired.contains(root) {
        return true;
      }
      if let Err(error) = watcher.unwatch(os_dir_path(root).as_std_path())
        && !matches!(error.kind, notify::ErrorKind::WatchNotFound)
      {
        tracing::warn!(?root, %error, "failed to unwatch directory link root");
        return true;
      }
      false
    });
  }
}

impl crate::scan::DirWatchHook for std::sync::Mutex<DiskWatcher> {
  fn watch_external(&self, dirs: &[InternedPath]) {
    self
      .lock()
      .expect("lock disk watcher")
      .watch_additional(dirs.iter().cloned());
  }
  fn watch_directory_links(&self, links: &DirectoryLinkIndex) {
    self
      .lock()
      .expect("lock disk watcher")
      .sync_directory_links(links);
  }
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

  let from_directory_link = event.user_data() == Some(DIRECTORY_LINK_WATCH);
  for (index, path) in event.paths.into_iter().enumerate() {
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
    let dispatch = |path: &InternedPath| {
      // Invalidate before filtering so suppressed events still refresh watch coverage.
      if !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_))) {
        trigger.analyzer.invalidate_path(path);
      }
      trigger.on_disk_event(path, kind, appeared, from_directory_link);
    };
    if from_directory_link {
      if let Some(physical) = Utf8Path::from_path(&path) {
        for logical in trigger.directory_links.logical_paths(physical) {
          dispatch(&logical);
        }
      }
    } else {
      dispatch(&InternedPath::from(path.assert_utf8()));
    }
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
    let paths: HashSet<_> = watcher.watch_patterns.keys().cloned().collect();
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

    let paths: HashSet<_> = watcher.watch_patterns.keys().cloned().collect();
    assert_eq!(paths.len(), 1);
    assert!(paths.contains(&InternedPath::from(other)));
  }
}
