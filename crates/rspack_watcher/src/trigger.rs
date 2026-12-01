use std::sync::{Arc, OnceLock, Weak};

use rspack_paths::{InternedPath, InternedPathDashSet};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::{FsEvent, FsEventKind};
#[cfg(test)]
use crate::watcher_manager::DirectorySubscriptions;
use crate::{
  EventBatch, ResolvedEvents, paths::PathManager, watch_event_source::WatchEventSource,
  watcher_manager::*,
};

#[cfg(test)]
impl ContextLookup for InternedPathDashSet {
  fn subscriptions(&self, path: &InternedPath) -> DirectorySubscriptions {
    DirectorySubscriptions {
      explicit: self.contains(path),
      parent: None,
    }
  }
}

struct DependencyFinder<'a, D = WatcherManager> {
  files: &'a InternedPathDashSet,
  directories: &'a D,
  missing: &'a InternedPathDashSet,
}

impl<D: ContextLookup> DependencyFinder<'_, D> {
  /// Finds all registered dependencies related to the given path.
  ///
  /// This method checks if the path is a directory or file and then determines if it is registered
  /// in the dependency sets. If it is a directory, it also recursively adds all parent directories
  /// that are registered as directories or missing.
  pub fn find_associated_event(
    &self,
    path: &InternedPath,
    kind: FsEventKind,
  ) -> Vec<(InternedPath, FsEventKind)> {
    let mut paths = Vec::new();

    let os_path = os_dir_path(path);
    if os_path.exists() {
      // If the given path is a directory and is registered as a directory, add it to the result.
      if os_path.is_dir() && self.contains_directory(path) {
        self.push_directory_targets(path, kind, self.missing.contains(path), &mut paths);
      }

      // If the given path is a file and is registered as a file, add it to the result.
      if os_path.is_file() && self.contains_file(path) {
        paths.push((path.clone(), kind));
      }
    } else if self.contains_path(path) {
      // If the path does not exist but is registered as missing, add it to the result.
      self.push_directory_targets(path, kind, self.contains_file(path), &mut paths);
    }

    self.collect_parent_dependencies(path, &mut paths);

    paths
  }

  fn push_directory_targets(
    &self,
    path: &InternedPath,
    kind: FsEventKind,
    include_direct_path: bool,
    paths: &mut Vec<(InternedPath, FsEventKind)>,
  ) {
    if self.directories.subscriptions(path).explicit {
      let logical_dirs = self.directories.logical_directories(path);
      paths.extend(
        logical_dirs
          .into_iter()
          .map(|logical_path| (logical_path, kind)),
      );
    }
    if include_direct_path && !paths.iter().any(|(existing, _)| existing == path) {
      paths.push((path.clone(), kind));
    }
  }

  /// Checks if the given path is registered as a file or missing.
  fn contains_file(&self, path: &InternedPath) -> bool {
    self.files.contains(path) || self.missing.contains(path)
  }

  /// Checks if the given path is registered as a directory or missing.
  fn contains_directory(&self, path: &InternedPath) -> bool {
    self.directories.subscriptions(path).explicit || self.missing.contains(path)
  }

  fn contains_path(&self, path: &InternedPath) -> bool {
    self.contains_file(path) || self.directories.subscriptions(path).explicit
  }

  fn collect_parent_dependencies(
    &self,
    path: &InternedPath,
    paths: &mut Vec<(InternedPath, FsEventKind)>,
  ) {
    let mut parent = path.parent().map(InternedPath::from);
    while let Some(directory) = parent {
      let subscriptions = self.directories.subscriptions(&directory);
      // An event can arrive before a new directory was scanned or after its members were swept.
      parent = subscriptions
        .parent
        .or_else(|| directory.parent().map(InternedPath::from));
      if subscriptions.explicit || self.missing.contains(&directory) {
        let include_missing = self.missing.contains(&directory);
        self.push_directory_targets(&directory, FsEventKind::Change, include_missing, paths);
      }
    }
  }
}

/// Classifies one raw file system event: drops what the `ignored` filter
/// rejects, normalizes the kind against the disk, and resolves which registered
/// dependencies the event should wake up.
///
/// Deliberately NOT run on the thread that reads events from the OS. One event
/// costs several `stat` calls, and a JS-backed `ignored` predicate costs a full
/// Node event loop turn; doing that inline stalls the reader, and on Linux the
/// inotify queue is bounded — a stalled reader means the kernel silently drops
/// events (`IN_Q_OVERFLOW`).
struct EventProcessor {
  /// Shared reference to the path register, which tracks watched files/directories/missing.
  path_manager: Arc<PathManager>,
  /// Sender for communicating file system events to the watcher executor.
  tx: UnboundedSender<ResolvedEvents>,
  source: Arc<OnceLock<Weak<WatchEventSource>>>,
}

/// `Trigger` is responsible for sending file system events to the event channel
/// when a relevant file or directory change is detected.
///
/// It only buffers: the OS watcher callback hands an event over and returns
/// immediately, and a dedicated thread drains the buffer one event at a time.
pub struct Trigger {
  pending: UnboundedSender<(InternedPath, FsEventKind, Origin)>,
  source: Arc<OnceLock<Weak<WatchEventSource>>>,
}

/// Where an event comes from.
#[derive(Clone, Copy)]
enum Origin {
  /// The OS watcher; `appeared` when it created or renamed the path into place,
  /// `raw_removed` when the raw OS event was a removal or rename-from,
  /// `file_remove` when the raw OS event specifically reported a non-directory unlink.
  Disk {
    appeared: bool,
    raw_removed: bool,
    file_remove: bool,
  },
  /// An explicit event supplied through `FsWatcher::trigger_event`.
  Injected,
  /// A scan, for what changed while the watch was not active yet: a file a
  /// context's initial scan found changed since the start time, or a
  /// registered path the scanner backfills. Already judged a change, it is
  /// never dropped as a duplicate or as attribute-only.
  Scan,
}

impl Trigger {
  /// Create a new `Trigger` with the given path register and event sender.
  pub fn new(path_manager: Arc<PathManager>, tx: UnboundedSender<ResolvedEvents>) -> Self {
    let (pending, mut incoming) = unbounded_channel::<(InternedPath, FsEventKind, Origin)>();
    let source = Arc::new(OnceLock::new());
    let processor = EventProcessor {
      path_manager,
      tx,
      source: Arc::clone(&source),
    };

    // One event at a time, in arrival order: the JS `ignored` predicate is
    // awaited, not blocked on, and the next event is not started until the
    // current one has been classified.
    //
    // Ends when the last `Trigger` is dropped and the channel closes.
    crate::spawn_current_thread_runtime(
      "rspack-fs-event-filter",
      Box::pin(async move {
        while let Some((path, kind, origin)) = incoming.recv().await {
          processor.process(&path, kind, origin).await;
        }
      }),
    );

    Self { pending, source }
  }

  pub(crate) fn attach_source(&self, source: Weak<WatchEventSource>) {
    let _ = self.source.set(source);
  }

  /// Queues an explicit event from `FsWatcher::trigger_event` without blocking.
  pub fn on_event(&self, path: &InternedPath, kind: FsEventKind) {
    if let Some(source) = self.source.get().and_then(Weak::upgrade) {
      source.invalidate_path(path);
    }
    let _ = self.pending.send((path.clone(), kind, Origin::Injected));
  }

  /// Preserves whether an OS event created or renamed a path into place,
  /// without treating ordinary directory changes as appearances.
  pub(crate) fn on_disk_event(
    &self,
    path: &InternedPath,
    kind: FsEventKind,
    appeared: bool,
    raw_removed: bool,
    file_remove: bool,
  ) {
    let _ = self.pending.send((
      path.clone(),
      kind,
      Origin::Disk {
        appeared,
        raw_removed,
        file_remove,
      },
    ));
  }

  /// A context's initial scan found `path` changed since the start time, while
  /// the watch was not active yet: like watchpack's initial scan, it is
  /// reported as found, never taken for an attribute-only event.
  pub(crate) fn on_scanned_change(&self, path: &InternedPath) {
    let _ = self
      .pending
      .send((path.clone(), FsEventKind::Change, Origin::Scan));
  }

  /// A sender for the scanner's backfilled events. They queue with the live
  /// ones, so whichever is processed last for a path ends as its state on
  /// disk: a removal backfilled for a file back on disk by then is a change.
  pub(crate) fn backfill_sender(&self) -> UnboundedSender<EventBatch> {
    let (tx, mut batches) = unbounded_channel::<EventBatch>();
    let pending = self.pending.clone();
    std::thread::Builder::new()
      .name("rspack-fs-scan-backfill".to_string())
      .spawn(move || {
        while let Some(batch) = batches.blocking_recv() {
          for event in batch {
            let _ = pending.send((event.path, event.kind, Origin::Scan));
          }
        }
      })
      .expect("spawn watcher scan backfill thread");
    tx
  }
}

impl EventProcessor {
  /// Called when a file system event occurs.
  /// Finds all dependencies related to the given path and triggers events for each.
  /// # Example
  /// Consider the following path register:
  ///
  /// ```bash
  /// - /path
  /// - /path/to
  /// - /path/to/file.js
  /// ```
  /// If the file `/path/to/file.js` is changed, the trigger will send an event for the following paths:
  /// - `/path`
  /// - `/path/to`
  async fn process(&self, path: &InternedPath, kind: FsEventKind, origin: Origin) {
    let (appeared, raw_removed) = match origin {
      Origin::Disk {
        appeared,
        raw_removed,
        ..
      } => (appeared, raw_removed),
      Origin::Injected => (kind == FsEventKind::Create, false),
      Origin::Scan => (false, false),
    };
    // Drop events inside ignored subtrees. The recursive-root watch delivers
    // events for unregistered paths (e.g. the build-output dir); left through,
    // `find_associated_event` bubbles them to a registered parent and triggers
    // a spurious rebuild.
    // A scan's event was filtered when the scan found the path.
    if !matches!(origin, Origin::Scan) && self.path_manager.is_ignored_path(path.as_ref()).await {
      return;
    }

    // A watched path that no longer exists on disk is a removal, regardless of
    // how the OS reported the event. macOS FSEvents reports an unlink as a
    // rename (`ModifyKind::Name` → `Change`), so normalize a `Change` whose
    // path is gone into a `Remove`, keeping the event kind consistent with
    // inotify (which already reports `Remove`). A delayed `Create` whose
    // path has already disappeared is also a removal. Done before the stale-event
    // filter below, which only applies to `Change`/`Create`.
    // The reverse holds too: a removal of a path back on disk (unlinked and
    // re-created) ends as the path's final state, like watchpack's lstat on
    // each event. Keep its records unless the absence was observed, so an
    // unchanged aged mtime is suppressed just as it is by watchpack. Explicit and
    // scanned removals already declare the old record invalid.
    let removed = kind == FsEventKind::Remove && !matches!(origin, Origin::Disk { .. });
    let initial_missing = removed && matches!(origin, Origin::Scan);
    let lstat = std::fs::symlink_metadata(os_dir_path(path)).ok();
    let exists = lstat.is_some();
    let kind = match kind {
      FsEventKind::Change | FsEventKind::Create if !exists => FsEventKind::Remove,
      FsEventKind::Remove if exists => FsEventKind::Change,
      kind => kind,
    };
    let is_dir_like = lstat
      .as_ref()
      .is_some_and(|meta| meta.is_dir() || meta.is_symlink());

    // `notify`'s inotify backend silently removes the kernel watch on `MOVED_FROM` /
    // `DELETE` / `DELETE_SELF`. If the path is already back on disk before classification
    // normalizes `Remove` -> `Change`, rebind any evicted watches before the stale-mtime
    // filter can return early (#93).
    if raw_removed && kind != FsEventKind::Remove {
      self.handle_raw_removal_back_on_disk(path, is_dir_like);
    }

    let accessor = self.path_manager.access();
    let is_watched_path = accessor.files().0.contains(path) || accessor.missing().0.contains(path);

    // Drop a removed path's record so it reads as `null`, like watchpack. A
    // directory moved or deleted as a whole is one event with no per-file
    // removals, so its descendants' records go with it. Only a path that can
    // hold records is swept, so deleting many unrelated files stays cheap.
    if removed || kind == FsEventKind::Remove {
      let may_contain_records = self.path_manager.may_contain_records(path);
      self.path_manager.remove_file_time(path);
      if may_contain_records {
        self.path_manager.remove_file_times_under(path);
      }
      if kind == FsEventKind::Remove && is_watched_path {
        self.path_manager.set_reported_file_removal(path);
      }
    }

    // Filter stale FSEvents: on macOS, FSEvents can deliver events for files
    // written before the watcher was created. Stat the file and compare mtime
    // against the recorded baseline to suppress events where nothing changed.
    // Apply the same suppression to Create for already-registered files, since
    // macOS may emit stale Create events for files that predate the watcher.
    // A registered-missing path takes its first record here, once it exists.
    if (kind == FsEventKind::Change || (kind == FsEventKind::Create && is_watched_path))
      && !self
        .path_manager
        .has_mtime_changed_with_meta(path, lstat.as_ref())
      && !matches!(origin, Origin::Scan)
    {
      return;
    }

    if kind != FsEventKind::Remove
      && !self
        .path_manager
        .set_context_entry(path, matches!(origin, Origin::Scan) || is_watched_path)
        .await
    {
      return;
    }
    self.path_manager.set_last_watch_events(path);
    self.sync_watch_source_after_event(path, kind, origin, is_dir_like);

    let finder = self.finder();
    let mut associated_event = finder.find_associated_event(path, kind);
    // A directory above changes with `path`, unless it is gone itself: an
    // event below it may arrive after the directory's own removal.
    // Its records go with it, as for `path` itself.
    let norm_path = normalize_dir_path(path);
    for (associated, associated_kind) in &mut associated_event {
      if associated != path
        && *associated_kind == FsEventKind::Change
        && std::fs::symlink_metadata(os_dir_path(associated)).is_err()
      {
        *associated_kind = FsEventKind::Remove;
        self.invalidate_path(associated);
        let may_contain_records = self.path_manager.may_contain_records(associated);
        self.path_manager.remove_file_time(associated);
        if may_contain_records {
          self.path_manager.remove_file_times_under(associated);
        }
      }
    }

    let context_removal = (kind == FsEventKind::Remove
      && !initial_missing
      && associated_event.iter().any(|(associated, kind)| {
        *kind == FsEventKind::Change && normalize_dir_path(associated) != norm_path
      }))
    .then(|| path.clone());
    let context_only_removal = context_removal.is_some() && !finder.contains_file(path);
    if context_removal.is_some() {
      associated_event.retain_mut(|(associated, associated_kind)| {
        if *associated_kind == FsEventKind::Remove && !finder.contains_file(associated) {
          *associated_kind = FsEventKind::Change;
          return normalize_dir_path(associated) != norm_path;
        }
        true
      });
    }
    let raw = (!associated_event.is_empty() && !context_only_removal).then(|| FsEvent {
      path: path.clone(),
      kind,
    });
    let mut recovered = Vec::new();
    if appeared
      && lstat
        .as_ref()
        .is_some_and(|meta| meta.is_dir() && !meta.is_symlink())
    {
      // On Linux, inotify adds a new directory's watch before emitting its
      // Create event, so files written before that watch existed are already
      // on disk; later writes produce their own events. On every backend, a
      // directory moved into place reports only itself. Recover registered
      // descendants here, off the OS reader thread. Duplicate events coalesce
      // in the aggregate sets. Cost is proportional to the new subtree; on
      // Linux it is comparable to notify's own add-watch walk.
      let mut directories = vec![path.clone()];
      while let Some(directory) = directories.pop() {
        let Ok(entries) = std::fs::read_dir(os_dir_path(&directory)) else {
          continue;
        };
        for entry in entries.flatten() {
          let Ok(file_type) = entry.file_type() else {
            continue;
          };
          let entry_path = InternedPath::from(entry.path());
          let is_registered = finder.contains_path(&entry_path);
          if !file_type.is_dir() && !is_registered {
            continue;
          }
          if self.path_manager.is_ignored_path(entry_path.as_ref()).await {
            continue;
          }

          let should_report = is_registered
            && (!finder.files.contains(&entry_path)
              || self.path_manager.has_mtime_changed(&entry_path));
          if should_report {
            let associated = finder.find_associated_event(&entry_path, FsEventKind::Create);
            if !associated.is_empty() {
              recovered.push(FsEvent {
                path: entry_path.clone(),
                kind: FsEventKind::Create,
              });
              associated_event.extend(associated);
            }
          }
          // DirEntry::file_type does not follow symlinks.
          if file_type.is_dir() {
            directories.push(entry_path);
          }
        }
      }
    }

    if matches!(origin, Origin::Scan) {
      self.invalidate_path(path);
      for (associated, _) in &associated_event {
        self.invalidate_path(associated);
      }
    }
    self.trigger_events(associated_event, raw, recovered, context_removal);
  }

  #[inline(never)]
  fn sync_watch_source_after_event(
    &self,
    path: &InternedPath,
    kind: FsEventKind,
    origin: Origin,
    is_dir_like: bool,
  ) {
    let Some(source) = self.source.get().and_then(Weak::upgrade) else {
      return;
    };
    if !source.is_non_recursive() {
      return;
    }
    let file_remove = matches!(
      origin,
      Origin::Disk {
        file_remove: true,
        ..
      }
    );
    let advance_anchor = matches!(origin, Origin::Disk { appeared: true, .. } | Origin::Scan)
      || (matches!(origin, Origin::Injected) && kind == FsEventKind::Create);
    if kind != FsEventKind::Remove && is_dir_like {
      let norm = normalize_dir_path(path);
      if let Err(err) = source.refresh_dir_watches_under(&norm) {
        warn_watch_op(path, "refresh directory watch", &err);
      }
      let mut pending = vec![norm];
      let mut subdirs = Vec::new();
      while let Some(dir) = pending.pop() {
        if let Some(watcher) = self.path_manager.watchers.get(&dir) {
          if watcher.parent_context.is_some() {
            subdirs.push(dir.clone());
          }
          for sub in &watcher.directories {
            pending.push(sub.clone());
          }
        }
      }
      if !subdirs.is_empty()
        && let Err(err) = source.watch_context_subdirs(&subdirs)
      {
        warn_watch_op(path, "watch context subdirectories", &err);
      }
    }
    if kind == FsEventKind::Remove {
      source.on_path_removed(&normalize_dir_path(path), file_remove);
    }
    if kind == FsEventKind::Remove || (advance_anchor && is_dir_like) {
      source.advance_anchors_for(path);
    }
  }

  #[inline(never)]
  fn handle_raw_removal_back_on_disk(&self, path: &InternedPath, is_dir_like: bool) {
    let Some(source) = self.source.get().and_then(Weak::upgrade) else {
      return;
    };
    if !source.is_non_recursive() {
      return;
    }
    let norm = normalize_dir_path(path);
    if is_dir_like {
      if let Err(err) = source.rebind_evicted_watches(&norm) {
        warn_watch_op(path, "rebind evicted directory watch", &err);
      }
    } else {
      source.on_path_removed(&norm, true);
    }
  }

  fn invalidate_path(&self, path: &InternedPath) {
    if let Some(source) = self.source.get().and_then(Weak::upgrade) {
      source.invalidate_path(path);
    }
  }
  /// Helper to construct a `DependencyFinder` for the current path register state.
  fn finder(&self) -> DependencyFinder<'_> {
    let accessor = self.path_manager.access();

    let files = accessor.files().0;
    let missing = accessor.missing().0;

    DependencyFinder {
      files,
      directories: &self.path_manager.watchers,
      missing,
    }
  }

  /// Sends a group of file system events for the given path and event kind.
  /// If the event is successfully sent, it returns true; otherwise, it returns false.
  fn trigger_events(
    &self,
    events: Vec<(InternedPath, FsEventKind)>,
    raw: Option<FsEvent>,
    recovered: EventBatch,
    context_removal: Option<InternedPath>,
  ) -> bool {
    self
      .tx
      .send(ResolvedEvents {
        dependencies: events
          .into_iter()
          .map(|(path, kind)| FsEvent { path, kind })
          .collect(),
        raw,
        recovered,
        context_removal,
      })
      .is_ok()
  }
}
#[cold]
#[inline(never)]
fn warn_watch_op(path: &InternedPath, op: &str, err: &rspack_error::Error) {
  tracing::warn!(
    target: "rspack_watcher::trigger",
    path = ?path,
    "failed to {op}: {err:?}",
  );
}

#[cfg(test)]
mod tests {

  use std::path::Path;

  use rspack_paths::InternedPath;

  use super::*;

  #[test]
  fn test_find_dependency_for_file() {
    let files = InternedPathDashSet::default();
    let directories = InternedPathDashSet::default();
    let missing = InternedPathDashSet::default();

    let file_0 = InternedPath::from(Path::new("/path/a/b/c/index.js"));
    let dir_0 = InternedPath::from(Path::new("/path/a/b"));
    files.insert(file_0.clone());

    directories.insert(dir_0.clone());
    let finder = DependencyFinder {
      files: &files,
      directories: &directories,
      missing: &missing,
    };

    let associated_events = finder.find_associated_event(&file_0, FsEventKind::Remove);

    assert_eq!(associated_events.len(), 2);

    assert!(associated_events.contains(&(file_0, FsEventKind::Remove)));
    assert!(associated_events.contains(&(dir_0, FsEventKind::Change)));
  }

  #[test]
  fn test_find_dependency_for_directory() {
    let files = InternedPathDashSet::default();
    let directories = InternedPathDashSet::default();
    let missing = InternedPathDashSet::default();

    let dir_0 = InternedPath::from(Path::new("/path/a/b/c"));
    let dir_1 = InternedPath::from(Path::new("/path/a/b"));

    directories.insert(dir_0.clone());
    directories.insert(dir_1.clone());

    let finder = DependencyFinder {
      files: &files,
      directories: &directories,
      missing: &missing,
    };

    let associated_events = finder.find_associated_event(
      &InternedPath::from(Path::new("/path/a/b/c/index.js")),
      FsEventKind::Create,
    );
    assert_eq!(associated_events.len(), 2);
    assert!(associated_events.contains(&(dir_0, FsEventKind::Change)));
    assert!(associated_events.contains(&(dir_1, FsEventKind::Change)));
  }
}
