use std::{
  borrow::Borrow,
  cmp::Ordering,
  collections::BTreeSet,
  ops::Bound,
  sync::{Arc, Mutex},
};

use notify::{
  Event, EventKind, RecommendedWatcher, Watcher,
  event::{ModifyKind, RenameMode},
};
use rspack_paths::{AssertUtf8, InternedPath, InternedPathMap};
use rspack_util::fx_hash::FxHashSet;
use smallvec::SmallVec;

use super::{EventSink, OsEvent};
use crate::{
  FsEventKind,
  graph::DirId,
  link_resolver::strip_windows_verbatim,
  paths::{normalize_dir_path, os_dir_path, owner_path},
};

pub(crate) struct NativeWatchEntry {
  pub(crate) dir_id: DirId,
  pub(crate) logical_path: InternedPath,
  pub(crate) canonical_path: InternedPath,
  pub(crate) watch_path: InternedPath,
  #[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
  pub(crate) active: bool,
}

#[derive(Clone, Eq, PartialEq)]
struct LexPath(InternedPath);

impl Ord for LexPath {
  fn cmp(&self, other: &Self) -> Ordering {
    self.0.as_str().cmp(other.0.as_str())
  }
}

impl PartialOrd for LexPath {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Borrow<str> for LexPath {
  fn borrow(&self) -> &str {
    self.0.as_str()
  }
}

fn descendant_prefix(path: &InternedPath) -> String {
  let s = path.as_str();
  if s.ends_with(['/', '\\']) {
    s.to_owned()
  } else {
    let sep = if cfg!(windows) && !s.contains('\\') && s.contains('/') {
      '/'
    } else {
      std::path::MAIN_SEPARATOR
    };
    let mut prefix = String::with_capacity(s.len() + 1);
    prefix.push_str(s);
    prefix.push(sep);
    prefix
  }
}

#[derive(Default)]
pub(crate) struct RouterState {
  /// Canonical (and logical symlink) directory path -> active `DirId`s bound to that directory.
  canonical_to_dirs: InternedPathMap<SmallVec<[DirId; 1]>>,
  /// Lexicographically sorted mirror of `canonical_to_dirs` keys for `O(log N + k)`
  /// descendant lookup when a folded ancestor directory is renamed or removed.
  sorted_paths: BTreeSet<LexPath>,
}

impl RouterState {
  pub(crate) fn insert(&mut self, canonical: InternedPath, dir_id: DirId) {
    let list = self.canonical_to_dirs.entry(canonical.clone()).or_default();
    if list.is_empty() {
      self.sorted_paths.insert(LexPath(canonical));
    }
    if !list.contains(&dir_id) {
      list.push(dir_id);
    }
  }

  pub(crate) fn remove(&mut self, canonical: &InternedPath, dir_id: DirId) {
    if let Some(list) = self.canonical_to_dirs.get_mut(canonical) {
      list.retain(|id| *id != dir_id);
      if list.is_empty() {
        self.canonical_to_dirs.remove(canonical);
        self.sorted_paths.remove(canonical.as_str());
      }
    }
  }

  pub(crate) fn clear(&mut self) {
    self.canonical_to_dirs.clear();
    self.sorted_paths.clear();
  }

  #[cfg_attr(not(any(target_os = "windows", feature = "testing")), allow(dead_code))]
  pub(crate) fn sync_from_entries<'a>(
    &mut self,
    entries: impl IntoIterator<Item = &'a NativeWatchEntry>,
  ) {
    self.clear();
    for entry in entries {
      self.insert(entry.canonical_path.clone(), entry.dir_id);
      if entry.logical_path != entry.canonical_path {
        self.insert(entry.logical_path.clone(), entry.dir_id);
      }
    }
  }

  fn collect_self_dirs(
    &self,
    path: &InternedPath,
    include_descendants: bool,
  ) -> SmallVec<[DirId; 1]> {
    let mut dirs: SmallVec<[DirId; 1]> = self
      .canonical_to_dirs
      .get(path)
      .map_or_default(|d| d.iter().copied().collect());
    if !include_descendants || self.sorted_paths.is_empty() {
      return dirs;
    }
    let prefix = descendant_prefix(path);
    let mut seen: Option<FxHashSet<DirId>> = None;
    for desc in self
      .sorted_paths
      .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
      .take_while(|p| p.0.as_str().starts_with(prefix.as_str()))
    {
      if let Some(list) = self.canonical_to_dirs.get(&desc.0) {
        let seen = seen.get_or_insert_with(|| dirs.iter().copied().collect());
        for &dir_id in list {
          if seen.insert(dir_id) {
            dirs.push(dir_id);
          }
        }
      }
    }
    dirs
  }
}

pub(crate) fn create_recommended_watcher(
  router: Arc<Mutex<RouterState>>,
  sink: EventSink,
) -> notify::Result<RecommendedWatcher> {
  let config = notify::Config::default().with_follow_symlinks(false);
  RecommendedWatcher::new(
    move |result: notify::Result<Event>| match result {
      Ok(event) => route_notify_event(event, &router, sink.as_ref()),
      Err(err) => {
        tracing::error!(target: "rspack_watcher::fs_event", "file watcher error: {err:?}");
        (sink)(OsEvent::RescanAll);
      }
    },
    config,
  )
}

pub(crate) fn format_watcher_init_error(err: &notify::Error) -> String {
  format!("Failed to create disk watcher: {err}")
}

fn normalized_watch_path(path: &InternedPath) -> InternedPath {
  #[cfg(windows)]
  if path.as_str().starts_with(r"\\?\") {
    return normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
      path.as_str().into(),
    )));
  }
  normalize_dir_path(path)
}

pub(crate) fn canonical_dir_key(path: &InternedPath) -> InternedPath {
  std::fs::canonicalize(os_dir_path(path).as_ref()).map_or_else(
    |_| normalized_watch_path(path),
    |real| {
      normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
        real.assert_utf8(),
      )))
    },
  )
}

pub(crate) fn os_watch_path(
  logical_path: &InternedPath,
  canonical_path: &InternedPath,
) -> InternedPath {
  if normalized_watch_path(logical_path) == *canonical_path {
    logical_path.clone()
  } else {
    canonical_path.clone()
  }
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn is_symlink_dir(path: &InternedPath) -> bool {
  std::fs::symlink_metadata(os_dir_path(path).as_ref())
    .is_ok_and(|meta| meta.file_type().is_symlink())
}

pub(crate) fn is_path_gone_on_disk(path: &InternedPath) -> bool {
  match std::fs::metadata(os_dir_path(path).as_std_path()) {
    Ok(meta) => !meta.is_dir(),
    Err(err) => matches!(
      err.kind(),
      std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    ),
  }
}

fn is_notify_error_missing(err: &notify::Error) -> bool {
  matches!(err.kind, notify::ErrorKind::PathNotFound)
    || matches!(
      &err.kind,
      notify::ErrorKind::Io(io_err)
        if matches!(
          io_err.kind(),
          std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        )
    )
}

pub(crate) fn is_notify_path_gone(path: &InternedPath, err: &notify::Error) -> bool {
  is_notify_error_missing(err) || is_path_gone_on_disk(path)
}

#[cfg_attr(
  not(any(target_os = "macos", target_os = "windows", feature = "testing")),
  allow(dead_code)
)]
pub(crate) fn is_notify_dir_gone(entry: &NativeWatchEntry, err: &notify::Error) -> bool {
  is_notify_path_gone(&entry.logical_path, err)
}

pub(crate) fn route_notify_event(
  event: Event,
  router: &Mutex<RouterState>,
  sink: &(dyn Fn(OsEvent) + Send + Sync),
) {
  if event.need_rescan() {
    sink(OsEvent::RescanAll);
  }
  if event.paths.is_empty() {
    return;
  }

  for (index, raw_path) in event.paths.into_iter().enumerate() {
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
    let appeared = kind == FsEventKind::Create;
    let is_remove_or_rename = kind == FsEventKind::Remove
      || (cfg!(target_os = "macos")
        && matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))));

    let path = normalize_dir_path(&InternedPath::from(strip_windows_verbatim(
      raw_path.assert_utf8(),
    )));
    let parent = owner_path(&path);
    let file_name = path.file_name().map(str::to_owned);

    let (parent_dirs, self_dirs): (SmallVec<[DirId; 2]>, SmallVec<[DirId; 1]>) = {
      let guard = router.lock().expect("router lock poisoned");
      let parent_dirs = parent
        .as_ref()
        .and_then(|p| guard.canonical_to_dirs.get(p))
        .map_or_default(|d| d.iter().copied().collect());
      let self_dirs = guard.collect_self_dirs(&path, is_remove_or_rename);
      (parent_dirs, self_dirs)
    };

    if is_remove_or_rename && kind != FsEventKind::Create && !self_dirs.is_empty() {
      sink(OsEvent::PathRemoved {
        event_path: path,
        filename: file_name,
        kind,
        parent_dirs,
        self_dirs,
      });
    } else {
      for dir_id in parent_dirs {
        sink(OsEvent::Entry {
          dir_id,
          filename: file_name.clone(),
          kind,
          appeared,
        });
      }
      if is_remove_or_rename {
        if !self_dirs.is_empty() {
          sink(OsEvent::PathInvalidated(path));
        }
        for dir_id in &self_dirs {
          sink(OsEvent::Entry {
            dir_id: *dir_id,
            filename: None,
            kind: FsEventKind::Remove,
            appeared: false,
          });
        }
      } else if matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Metadata(_) | ModifyKind::Any)
      ) {
        for dir_id in &self_dirs {
          sink(OsEvent::Entry {
            dir_id: *dir_id,
            filename: None,
            kind: FsEventKind::Change,
            appeared: false,
          });
        }
      }
    }
  }
}
