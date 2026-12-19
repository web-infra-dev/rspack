use std::{io::Write, time::Duration};

use notify::{
  Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap, InternedPathSet};
#[cfg(test)]
use rspack_util::fx_hash::FxHashSet as HashSet;

use super::{EventSink, OsEvent, WatchEventSource};
use crate::{
  FsEvent, FsEventKind, WatchPattern,
  paths::{normalize_dir_path, os_dir_path},
};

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

/// Native OS watch adapter backed by `notify::RecommendedWatcher`.
pub(crate) struct NativeEventSource {
  inner: Option<RecommendedWatcher>,
  watch_patterns: InternedPathMap<WatchState>,
}

impl NativeEventSource {
  pub(crate) fn new(poll_interval: Option<u32>, sink: EventSink) -> Self {
    let config = match poll_interval {
      Some(poll) => notify::Config::default()
        .with_follow_symlinks(false)
        .with_poll_interval(Duration::from_millis(u64::from(poll))),
      None => notify::Config::default().with_follow_symlinks(false),
    };

    let inner = RecommendedWatcher::new(
      move |result: notify::Result<Event>| match result {
        Ok(event) => translate_notify_event(event, sink.as_ref()),
        Err(err) => {
          tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {err:?}");
          // A worker's nonblocking stderr can be full. eprintln! would panic on EAGAIN.
          let _ = writeln!(std::io::stderr(), "Error in file watcher: {err:?}");
        }
      },
      config,
    )
    .expect("Failed to create disk watcher");

    Self {
      inner: Some(inner),
      watch_patterns: InternedPathMap::default(),
    }
  }
}

impl WatchEventSource for NativeEventSource {
  fn sync_patterns(
    &mut self,
    patterns: &mut dyn Iterator<Item = WatchPattern>,
    external: &InternedPathSet,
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
    for path in external {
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

  fn invalidate_removed_directory(&mut self, dir: &InternedPath, parent: &InternedPath) {
    if !self.watch_patterns.contains_key(dir) {
      return;
    }
    let previous = self.watch_patterns.get(parent);
    let temporary = matches!(previous, None | Some(WatchState::TemporaryParent));
    self.watch_additional(std::slice::from_ref(parent));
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
  fn watch_additional(&mut self, dirs: &[InternedPath]) {
    let Some(watcher) = &mut self.inner else {
      return;
    };
    for dir in dirs {
      let path = normalize_dir_path(dir);
      let mode = match self.watch_patterns.get(&path) {
        Some(WatchState::Stale(mode)) => *mode,
        None | Some(WatchState::TemporaryParent) => RecursiveMode::NonRecursive,
        Some(WatchState::Active(_) | WatchState::Failed) => continue,
      };
      // A directory can disappear again before registration. Leave stale
      // watches retryable with their original mode on the next discovery.
      let dir = os_dir_path(&path);
      if watcher.watch(dir.as_std_path(), mode).is_ok() {
        self.watch_patterns.insert(path, WatchState::Active(mode));
      }
    }
  }

  fn close(&mut self) {
    std::mem::drop(self.inner.take());
  }
}

pub(crate) fn translate_notify_event(event: Event, sink: &(dyn Fn(OsEvent) + Send + Sync)) {
  tracing::debug!(
    target: "rspack_watcher::fs_event",
    kind = ?event.kind,
    paths = ?event.paths,
    "fs_event",
  );

  if event.need_rescan() {
    sink(OsEvent::RescanAll);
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
    let invalidate_analyzer = !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_)));
    sink(OsEvent::Path {
      event: FsEvent::new(path, kind),
      appeared,
      invalidate_analyzer,
    });
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use rspack_paths::{AssertUtf8, InternedPath};

  use super::*;

  fn create_native_source() -> NativeEventSource {
    NativeEventSource::new(None, Arc::new(|_| {}))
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

    let mut watcher = create_native_source();

    // First watch: {A, B}
    watcher
      .sync_patterns(
        &mut [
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
        &InternedPathSet::default(),
      )
      .unwrap();
    assert_eq!(watcher.watch_patterns.len(), 2);

    // Second watch: {B, C} — A should be removed
    watcher
      .sync_patterns(
        &mut [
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
        &InternedPathSet::default(),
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

    let mut watcher = create_native_source();
    watcher
      .sync_patterns(
        &mut std::iter::once(WatchPattern {
          path: InternedPath::from(dir.clone()),
          mode: notify::RecursiveMode::Recursive,
        }),
        &InternedPathSet::default(),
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
      .sync_patterns(
        &mut std::iter::once(WatchPattern {
          path: InternedPath::from(other.clone()),
          mode: notify::RecursiveMode::NonRecursive,
        }),
        &InternedPathSet::default(),
      )
      .unwrap();

    let paths: HashSet<_> = watcher.watch_patterns.keys().cloned().collect();
    assert_eq!(paths.len(), 1);
    assert!(paths.contains(&InternedPath::from(other)));
  }
}
