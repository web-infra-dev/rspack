use std::{
  sync::{Arc, RwLock},
  time::Duration,
};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap, InternedPathSet, Utf8Path};
#[cfg(test)]
use rspack_util::fx_hash::FxHashSet as HashSet;

use crate::{
  FsEvent, FsEventKind, WatchPattern,
  analyzer::Analyzer,
  context_links::ContextLinks,
  directory_links::{DirectoryLinkIndex, common_roots},
  trigger,
  watcher_manager::*,
};

// Windows can spell the same root with or without a verbatim prefix.
// Match the spelling used by canonical link targets, then restore the
// original prefix for subscribers of the primary root.
struct PrimaryRoot {
  original: InternedPath,
  physical: InternedPath,
}

impl PrimaryRoot {
  fn new(path: &InternedPath) -> Self {
    let original = normalize_dir_path(path);
    #[cfg(windows)]
    let physical = InternedPath::from(crate::link_resolver::strip_windows_verbatim(
      original.to_path_buf(),
    ));
    #[cfg(not(windows))]
    let physical = original.clone();
    Self { original, physical }
  }

  fn reported_path(&self, path: &Utf8Path) -> Option<InternedPath> {
    let suffix = path.strip_prefix(self.physical.as_path()).ok()?;
    Some(if self.original == self.physical {
      InternedPath::from(path)
    } else if suffix.as_str().is_empty() {
      self.original.clone()
    } else {
      InternedPath::from(self.original.join(suffix))
    })
  }
}

// The recursive root can also cover unrelated siblings. Route only paths
// that were requested by the analyzer or one of the link indexes.
pub(crate) struct RecursiveWatch {
  primary: RwLock<Option<PrimaryRoot>>,
  files: Arc<ContextLinks>,
  directories: Arc<DirectoryLinkIndex>,
}

impl RecursiveWatch {
  pub(crate) fn new(manager: &WatcherManager) -> Self {
    Self {
      primary: Default::default(),
      files: Arc::clone(&manager.links),
      directories: Arc::clone(&manager.directory_links),
    }
  }

  fn dispatch(&self, path: &Utf8Path, emit: impl Fn(InternedPath, bool)) {
    for logical in self.directories.logical_paths(path) {
      emit(logical, true);
    }
    let primary = self
      .primary
      .read()
      .expect("read watch root")
      .as_ref()
      .and_then(|root| root.reported_path(path));
    if let Some(primary) = primary {
      let is_physical = primary.as_path() == path;
      emit(primary, false);
      if is_physical {
        return;
      }
    }
    if let Some(target) = self.files.watched_target(path) {
      emit(target, false);
    }
  }
}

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
  recursive: Option<Arc<RecursiveWatch>>,
  watch_patterns: InternedPathMap<WatchState>,
}

impl DiskWatcher {
  /// Creates a new `DiskWatcher` with the given configuration and trigger.
  pub fn new(
    follow_symlinks: bool,
    poll_interval: Option<u32>,
    trigger: Arc<trigger::EventTrigger<impl Analyzer>>,
  ) -> Self {
    let config = match poll_interval {
      Some(poll) => notify::Config::default()
        .with_follow_symlinks(false)
        .with_poll_interval(Duration::from_millis(u64::from(poll))),
      None => notify::Config::default().with_follow_symlinks(false),
    };

    let recursive = if follow_symlinks {
      trigger.recursive.clone()
    } else {
      None
    };
    let inner = RecommendedWatcher::new(
      move |result: notify::Result<Event>| match result {
        Ok(event) => handle_event(event, trigger.as_ref()),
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
      recursive,
      watch_patterns: InternedPathMap::default(),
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
    if let Some(recursive) = self.recursive.clone() {
      let mut patterns = patterns;
      let primary = patterns
        .next()
        .map(|pattern| PrimaryRoot::new(&pattern.path));
      debug_assert!(patterns.next().is_none(), "expected one analyzer root");
      let directories = recursive.directories.roots();
      let roots = common_roots(
        primary
          .iter()
          .map(|root| &root.physical)
          .chain(&external)
          .chain(&directories)
          .map(InternedPath::as_path),
      );
      self.watch_recursive(roots)?;
      *recursive.primary.write().expect("write watch root") = primary;
      return Ok(());
    }
    self.install_patterns(patterns, external)
  }

  fn watch_recursive(&mut self, roots: InternedPathSet) -> rspack_error::Result<()> {
    self.install_patterns(
      roots.into_iter().map(|path| WatchPattern {
        path,
        mode: RecursiveMode::Recursive,
      }),
      Default::default(),
    )
  }

  fn install_patterns(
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
      let result = watcher.watch(os_dir_path(path).as_std_path(), mode);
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
    if self.recursive.is_some() {
      let added: Vec<_> = dirs.into_iter().collect();
      if added.is_empty() {
        return;
      }
      let roots = common_roots(
        self
          .watch_patterns
          .keys()
          .chain(&added)
          .map(InternedPath::as_path),
      );
      if let Err(error) = self.watch_recursive(roots) {
        tracing::warn!(%error, "failed to extend recursive watch");
      }
      return;
    }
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
      if watcher
        .watch(os_dir_path(&path).as_std_path(), mode)
        .is_ok()
      {
        self.watch_patterns.insert(path, WatchState::Active(mode));
      }
    }
  }

  pub fn close(&mut self) {
    // the trigger.tx is dropped in the FsWatcher
    self.recursive = None;
    std::mem::drop(self.inner.take());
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
      .watch_additional(links.roots());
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

pub(crate) fn handle_event(event: Event, trigger: &trigger::EventTrigger<impl Analyzer>) {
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
    let dispatch = |path: InternedPath, from_directory_link| {
      // Invalidate before filtering so suppressed events still refresh watch coverage.
      if !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_))) {
        trigger.analyzer.invalidate_path(&path);
      }
      trigger.on_disk_event(FsEvent::new(path, kind), appeared, from_directory_link);
    };
    if let Some(recursive) = &trigger.recursive {
      let Some(physical) = Utf8Path::from_path(&path) else {
        continue;
      };
      recursive.dispatch(physical, dispatch);
    } else {
      dispatch(InternedPath::from(path.assert_utf8()), false);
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
