use rspack_paths::InternedPath;

use crate::{link_resolver::FileLink, paths::LogicalPath};

slotmap::new_key_type! {
  pub(crate) struct DirId;
  pub(crate) struct SubId;
}

/// Target of a [`Subscription`] inside a single [`super::DirNode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SubTarget {
  /// Watches the directory itself and up to `depth` levels of subdirectories (`u32::MAX` for infinite).
  SelfDir { depth: u32 },
  /// Watches a single direct child entry (file, missing path, subdir name, or symlink itself).
  Entry(InternedPath),
}

/// Kind of top-level logical entry subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ExternalEntryKind {
  File,
  Missing,
  /// Intermediate symlink hop for a top-level file or missing subscription.
  FileHop,
  /// Intermediate symlink hop for a top-level directory subscription.
  DirHop,
}

impl ExternalEntryKind {
  pub(crate) fn is_file_level(self) -> bool {
    matches!(self, Self::File | Self::FileHop | Self::DirHop)
  }

  pub(crate) fn is_file_subscription(self) -> bool {
    matches!(self, Self::File | Self::FileHop)
  }
}

#[cfg(feature = "testing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatcherSubKind {
  File,
  Missing,
  DirectoryHop,
}

#[cfg(feature = "testing")]
impl From<WatcherSubKind> for ExternalEntryKind {
  fn from(kind: WatcherSubKind) -> Self {
    match kind {
      WatcherSubKind::File => Self::File,
      WatcherSubKind::Missing => Self::Missing,
      WatcherSubKind::DirectoryHop => Self::DirHop,
    }
  }
}

/// Who receives events emitted on a [`Subscription`] edge.
#[derive(Debug, Clone)]
pub(crate) enum SubConsumer {
  ExternalEntry {
    kind: ExternalEntryKind,
    logical: LogicalPath,
  },
  ExternalDir {
    logical: LogicalPath,
  },
  /// Watches inside a recovered `missing` directory so edits to children notify it.
  MissingDir {
    logical: LogicalPath,
  },
  /// Parent directory watching a child directory.
  NestedChild {
    parent_dir: DirId,
  },
  /// Absent or non-followed symlink child directory guarding its entry inside its parent directory.
  ParentGuard {
    child_dir: DirId,
  },
  /// Context file symlink forwarding target file events back to `link_dir` at `link_path`.
  SymlinkFileTarget {
    link_dir: DirId,
    link_path: InternedPath,
  },
}

#[derive(Debug, Clone)]
pub(crate) struct Subscription {
  pub(crate) dir: DirId,
  pub(crate) target: SubTarget,
  pub(crate) start_time: u64,
  pub(crate) consumer: SubConsumer,
  pub(crate) closed: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum ChildDirState {
  KnownOnly,
  Nested { sub: SubId },
}

#[derive(Debug, Clone)]
pub(crate) enum FileLinkTarget {
  Watched { real_path: InternedPath, sub: SubId },
  Ignored(InternedPath),
}

impl FileLinkTarget {
  pub(crate) fn watched_path(&self) -> Option<&InternedPath> {
    match self {
      Self::Watched { real_path, .. } => Some(real_path),
      Self::Ignored(_) => None,
    }
  }

  pub(crate) fn matches_file_link(&self, link: &FileLink) -> bool {
    match (self, link) {
      (Self::Watched { real_path, .. }, FileLink::Resolved(p)) => real_path == p,
      (Self::Ignored(a), FileLink::Ignored(b)) => a == b,
      _ => false,
    }
  }
}

#[derive(Debug, Clone)]
pub(crate) struct SymlinkFileBinding {
  pub(crate) target: FileLinkTarget,
  pub(crate) target_missing: bool,
}

pub(crate) enum NestedAttachPlan {
  None,
  RescanSelf,
  AttachSubdirs(Vec<InternedPath>),
}
