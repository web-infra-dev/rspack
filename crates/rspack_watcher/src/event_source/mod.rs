pub(crate) mod native;

use std::sync::{Arc, Mutex, Weak};

use rspack_paths::{InternedPath, InternedPathSet};

use crate::{FsEvent, WatchPattern};

/// Raw OS-level notification translated from the underlying filesystem watcher.
#[derive(Debug, Clone)]
pub(crate) enum OsEvent {
  Path {
    event: FsEvent,
    appeared: bool,
    invalidate_analyzer: bool,
  },
  RescanAll,
}

pub(crate) type EventSink = Arc<dyn Fn(OsEvent) + Send + Sync>;

pub(crate) trait WatchEventSource: Send {
  fn sync_patterns(
    &mut self,
    patterns: &mut dyn Iterator<Item = WatchPattern>,
    external: &InternedPathSet,
  ) -> rspack_error::Result<()>;

  fn watch_additional(&mut self, dirs: &[InternedPath]);

  fn invalidate_removed_directory(&mut self, dir: &InternedPath, parent: &InternedPath);

  fn close(&mut self);
}

pub(crate) type SharedEventSource = Arc<Mutex<Box<dyn WatchEventSource>>>;
pub(crate) type WeakEventSource = Weak<Mutex<Box<dyn WatchEventSource>>>;

impl crate::scan::DirWatchHook for std::sync::Mutex<Box<dyn WatchEventSource>> {
  fn watch_external(&self, dirs: &[InternedPath]) {
    self
      .lock()
      .expect("lock event source")
      .watch_additional(dirs);
  }

  fn watch_dirs(&self, dirs: &[InternedPath]) {
    if crate::USE_DIRECTORY_WATCHES {
      self
        .lock()
        .expect("lock event source")
        .watch_additional(dirs);
    }
  }
}
