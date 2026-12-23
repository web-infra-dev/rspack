use std::{sync::Arc, time::SystemTime};

use rspack_paths::InternedPath;
use smallvec::SmallVec;

use crate::{paths::LogicalPath, scan::ScanMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileLink {
  Resolved(InternedPath),
  // Keep the target identity for retargets without subscribing to it.
  Ignored(InternedPath),
}

slotmap::new_key_type! {
  pub(crate) struct DirId;
  pub(crate) struct SubId;
  pub(crate) struct ScopeId;
  pub(crate) struct OsWatchId;
}

/// Target of a [`Subscription`] inside a single [`DirNode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SubTarget {
  /// Watches the directory itself and up to `depth` levels of subdirectories (`u32::MAX` for infinite).
  SelfDir { depth: u32 },
  /// Watches a single direct child entry (file, missing path, subdir name, or symlink itself).
  Entry(InternedPath),
}

/// Kind of top-level logical entry subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalEntryKind {
  File,
  Missing,
  FileAndMissing,
  /// Intermediate symlink hop for a top-level file or missing subscription.
  FileHop,
  /// Intermediate symlink hop for a top-level directory subscription.
  DirHop,
}

impl ExternalEntryKind {
  pub(crate) fn from_membership(in_files: bool, in_missing: bool) -> Option<Self> {
    match (in_files, in_missing) {
      (true, true) => Some(Self::FileAndMissing),
      (true, false) => Some(Self::File),
      (false, true) => Some(Self::Missing),
      (false, false) => None,
    }
  }

  pub(crate) fn has_missing(self) -> bool {
    matches!(self, Self::Missing | Self::FileAndMissing)
  }

  pub(crate) fn is_file_level(self) -> bool {
    matches!(
      self,
      Self::File | Self::FileAndMissing | Self::FileHop | Self::DirHop
    )
  }

  pub(crate) fn is_hop(self) -> bool {
    matches!(self, Self::FileHop | Self::DirHop)
  }
}

/// Logical subscription category owned by `WatcherEngine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LogicalKind {
  File,
  Directory,
  Missing,
}

/// Who receives events emitted on a [`Subscription`] edge.
#[derive(Debug, Clone)]
pub(crate) enum SubConsumer {
  ExternalEntry {
    kind: ExternalEntryKind,
    logical: LogicalPath,
    /// Suppresses initial-missing removals when retargeted to a not-yet-created file.
    suppress_initial_missing: bool,
  },
  ExternalDir {
    logical: LogicalPath,
    /// Suppresses initial-missing removals when retargeted to a missing directory.
    suppress_initial_missing: bool,
  },
  /// Parent directory watching a child directory (plain subdir or context dir symlink).
  NestedChild {
    parent_dir: DirId,
    entry_path: InternedPath,
    appeared: bool,
  },
  /// Absent/symlink/standalone child directory guarding its entry inside its parent directory.
  ParentGuard { child_dir: DirId },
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
  pub(crate) detached: bool,
}

impl Subscription {
  pub(crate) fn is_active(&self) -> bool {
    !self.closed && !self.detached
  }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LogicalSub {
  pub(crate) target_sub: Option<SubId>,
  pub(crate) hop_subs: SmallVec<[SubId; 2]>,
  pub(crate) rebind_seq: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct LogicalEntry {
  pub(crate) file_start_time: Option<u64>,
  pub(crate) missing_start_time: Option<u64>,
  pub(crate) sub: LogicalSub,
}

impl LogicalEntry {
  pub(crate) fn in_files(&self) -> bool {
    self.file_start_time.is_some()
  }

  pub(crate) fn in_missing(&self) -> bool {
    self.missing_start_time.is_some()
  }

  pub(crate) fn entry_kind(&self) -> Option<ExternalEntryKind> {
    ExternalEntryKind::from_membership(self.in_files(), self.in_missing())
  }

  pub(crate) fn effective_start_time(&self) -> Option<u64> {
    match (self.file_start_time, self.missing_start_time) {
      (Some(a), Some(b)) => Some(a.min(b)),
      (Some(a), None) | (None, Some(a)) => Some(a),
      (None, None) => None,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChangeKind {
  Add,
  AddDir,
  Change,
  Unlink,
  UnlinkDir,
}

/// Pure data event emitted by a local `DirNode` mutation and routed along edges by `drain_dispatch`.
#[derive(Debug, Clone)]
pub(crate) enum DirEvent {
  EntryChanged {
    dir: DirId,
    entry: InternedPath,
    mtime: u64,
    raw_mtime: Option<SystemTime>,
    initial: bool,
    kind: ChangeKind,
    is_symlink: bool,
  },
  EntryRemoved {
    dir: DirId,
    entry: InternedPath,
  },
  EntryInitialMissing {
    dir: DirId,
    entry: InternedPath,
  },
  DirChanged {
    dir: DirId,
    item: InternedPath,
    safe_time: u64,
    initial: bool,
    kind: ChangeKind,
  },
  DirRemoved {
    dir: DirId,
  },
  DirInitialMissing {
    dir: DirId,
  },
}

/// Cross-node side effects requested by a local `DirNode` mutation and executed by `WatcherEngine`.
#[derive(Debug, Clone)]
pub(crate) enum DirEffect {
  ScheduleScan {
    dir: DirId,
    mode: ScanMode,
  },
  AttachNestedChild {
    parent: DirId,
    entry_path: InternedPath,
    target_dir: InternedPath,
    real_path: Option<InternedPath>,
    appeared: bool,
  },
  UpdateSymlinkFileTarget {
    link_dir: DirId,
    link_path: InternedPath,
    next: Option<FileLink>,
  },
  CloseSub(SubId),
  ReleaseSymlinkScopeTarget {
    scope: ScopeId,
    real_path: InternedPath,
    entry_path: InternedPath,
  },
  ForgetWaitingSymlink {
    scope: ScopeId,
    dir: DirId,
    entry_path: Option<InternedPath>,
  },
  EnterAbsentState {
    dir: DirId,
    gone: bool,
  },
  RecoverDirectory {
    dir: DirId,
    mtime: u64,
  },
  SweepMissingAncestors {
    start: InternedPath,
  },
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedTargets {
  pub(crate) target: Option<InternedPath>,
  pub(crate) hops: Vec<InternedPath>,
}

#[derive(Debug, Clone)]
pub(crate) struct ScannedItem {
  pub(crate) path: InternedPath,
  pub(crate) is_dir: bool,
  pub(crate) is_symlink: bool,
  pub(crate) mtime: Option<SystemTime>,
  pub(crate) birthtime: SystemTime,
  pub(crate) file_link: Option<FileLink>,
  pub(crate) dir_link_real_path: Option<InternedPath>,
}

#[derive(Debug, Clone)]
pub(crate) enum ScanOutcome {
  Aborted,
  Unreadable {
    gone: bool,
  },
  Entries {
    dir_mtime: Option<SystemTime>,
    entries: Vec<ScannedItem>,
  },
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LiveStatFlags {
  pub(crate) appeared: bool,
  pub(crate) explicit_remove: bool,
  pub(crate) injected: bool,
  pub(crate) suppress_dir_events: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum IgnoredEntryState {
  Missing { dir_missing: bool },
  Present { is_dir: bool },
}

#[derive(Debug, Clone)]
pub(crate) enum SymlinkTarget {
  Unresolved,
  File(FileLink),
  Directory(InternedPath),
}

#[derive(Debug, Clone)]
pub(crate) enum PresentEntry {
  File {
    mtime: Option<SystemTime>,
  },
  Directory {
    mtime: Option<SystemTime>,
    birthtime: SystemTime,
  },
  Symlink {
    mtime: Option<SystemTime>,
    target: SymlinkTarget,
  },
}

#[derive(Debug, Clone)]
pub(crate) enum EntryStatOutcome {
  Missing { dir_missing: bool },
  Ignored(IgnoredEntryState),
  Present(PresentEntry),
}

impl EntryStatOutcome {
  pub(crate) fn is_missing(&self) -> bool {
    matches!(
      self,
      Self::Missing { .. } | Self::Ignored(IgnoredEntryState::Missing { .. })
    )
  }

  pub(crate) fn is_present_dir(&self) -> bool {
    matches!(
      self,
      Self::Present(PresentEntry::Directory { .. })
        | Self::Ignored(IgnoredEntryState::Present { is_dir: true })
    )
  }
}

pub(crate) type RealChain = Arc<[InternedPath]>;
