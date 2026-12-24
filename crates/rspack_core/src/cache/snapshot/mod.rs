mod file_system_info;

use rspack_cacheable::{
  cacheable,
  with::{AsInner, AsOption},
};
use rspack_hash::{HashFunction, RspackHash, RspackHashDigest, RspackHasher};
use rspack_paths::{InternedPathMap, InternedPathSet};

pub use self::file_system_info::{FileSystemInfo, SnapshotValidationResult};

/// Timestamp information captured for a file.
///
/// `safe_time` mirrors webpack's filesystem-accuracy guard. A timestamp newer
/// than a snapshot's start time cannot prove that the file stayed unchanged
/// while the snapshot was being created.
///
/// See webpack's filesystem entry data structures:
/// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/FileSystemInfo.js#L75-L132
#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub struct FileSystemInfoEntry {
  #[rspack_hash(skip)]
  safe_time: u64,
  #[rspack_hash(null_if_none)]
  timestamp: Option<u64>,
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub enum FileHash {
  Digest(RspackHashDigest),
  Directory,
  Special,
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub struct TimestampAndHash {
  #[rspack_hash(skip)]
  safe_time: u64,
  #[rspack_hash(skip)]
  timestamp: Option<u64>,
  hash: FileHash,
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub struct ContextFileSystemInfoEntry {
  #[rspack_hash(skip)]
  safe_time: u64,
  timestamp_hash: RspackHashDigest,
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub struct ContextTimestampAndHash {
  #[rspack_hash(skip)]
  safe_time: u64,
  #[rspack_hash(skip)]
  timestamp_hash: RspackHashDigest,
  hash: RspackHashDigest,
}

/// A missing directory can be blocked by a file. Its contents are irrelevant,
/// but replacing it with a directory can change resolution.
#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq, RspackHash)]
pub(super) enum PathKind {
  Missing,
  NonDirectory,
  Directory,
}

/// Serializable filesystem state captured by [`FileSystemInfo`].
///
/// The optional maps follow webpack's `Snapshot` layout: a snapshot allocates
/// only the collections required by its strategy. Children are reserved for
/// shared snapshots; ordinary build-dependency merges combine their maps
/// directly.
///
/// See webpack's `Snapshot` data structure:
/// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/FileSystemInfo.js#L303-L665
#[cacheable]
#[derive(Debug, Default, Clone, RspackHash)]
pub struct Snapshot {
  #[rspack_hash(skip)]
  pub(super) start_time: Option<u64>,
  // Default snapshots use timestamps, with or without hashes. Only box the hash-only maps.
  pub(super) file_timestamps: Option<InternedPathMap<Option<FileSystemInfoEntry>>>,
  #[cacheable(with=AsOption<AsInner>)]
  pub(super) file_hashes: Option<Box<InternedPathMap<Option<FileHash>>>>,
  pub(super) file_timestamp_hashes: Option<InternedPathMap<Option<TimestampAndHash>>>,
  pub(super) context_timestamps: Option<InternedPathMap<Option<ContextFileSystemInfoEntry>>>,
  #[cacheable(with=AsOption<AsInner>)]
  pub(super) context_hashes: Option<Box<InternedPathMap<Option<RspackHashDigest>>>>,
  pub(super) context_timestamp_hashes: Option<InternedPathMap<Option<ContextTimestampAndHash>>>,
  pub(super) missing_path_kinds: Option<InternedPathMap<PathKind>>,
  pub(super) managed_item_info: Option<InternedPathMap<String>>,
  pub(super) managed_files: Option<InternedPathSet>,
  pub(super) managed_contexts: Option<InternedPathSet>,
  pub(super) managed_missing: Option<InternedPathSet>,
  #[cacheable(omit_bounds)]
  pub(super) children: Option<Vec<Snapshot>>,
}

impl Snapshot {
  /// Folds snapshot entries into a deterministic fingerprint without `start_time` or `safe_time`.
  pub(crate) fn fingerprint(&self) -> u64 {
    let mut hasher = RspackHasher::new(&HashFunction::Xxhash64);
    self.hash(&mut hasher);
    hasher.finish()
  }

  /// See webpack's snapshot merge implementation:
  /// https://github.com/webpack/webpack/blob/ce97d583e1cd8f3e47b70737de72e91b567a8497/lib/FileSystemInfo.js#L3081-L3166
  pub(super) fn merge(&mut self, other: Self) {
    self.start_time = match (self.start_time, other.start_time) {
      (Some(first), Some(second)) => Some(first.min(second)),
      (first, second) => first.or(second),
    };
    merge_maps(&mut self.file_timestamps, other.file_timestamps);
    merge_boxed_maps(&mut self.file_hashes, other.file_hashes);
    merge_maps(&mut self.file_timestamp_hashes, other.file_timestamp_hashes);
    merge_maps(&mut self.context_timestamps, other.context_timestamps);
    merge_boxed_maps(&mut self.context_hashes, other.context_hashes);
    merge_maps(
      &mut self.context_timestamp_hashes,
      other.context_timestamp_hashes,
    );
    merge_maps(&mut self.missing_path_kinds, other.missing_path_kinds);
    merge_maps(&mut self.managed_item_info, other.managed_item_info);
    merge_sets(&mut self.managed_files, other.managed_files);
    merge_sets(&mut self.managed_contexts, other.managed_contexts);
    merge_sets(&mut self.managed_missing, other.managed_missing);

    if let Some(children) = other.children
      && !children.is_empty()
    {
      self.children.get_or_insert_default().extend(children);
    }
  }
}

fn merge_boxed_maps<T>(
  target: &mut Option<Box<InternedPathMap<T>>>,
  source: Option<Box<InternedPathMap<T>>>,
) {
  if let Some(source) = source
    && !source.is_empty()
  {
    if let Some(target) = target {
      target.extend(*source);
    } else {
      *target = Some(source);
    }
  }
}

fn merge_maps<T>(target: &mut Option<InternedPathMap<T>>, source: Option<InternedPathMap<T>>) {
  let Some(source) = source else {
    return;
  };
  if source.is_empty() {
    return;
  }
  target.get_or_insert_default().extend(source);
}

fn merge_sets(target: &mut Option<InternedPathSet>, source: Option<InternedPathSet>) {
  let Some(source) = source else {
    return;
  };
  if source.is_empty() {
    return;
  }
  target.get_or_insert_default().extend(source);
}
