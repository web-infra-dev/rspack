use std::{
  borrow::{Borrow, Cow},
  collections::{HashMap, HashSet},
  hash::BuildHasherDefault,
};

#[cfg(not(unix))]
use rspack_paths::Utf8PathBuf as PathBuf;
use rspack_paths::{IdentityHasher, InternedPath, Utf8Path as Path};

pub fn normalize_dir_path(path: &InternedPath) -> InternedPath {
  let s = path.as_str();
  #[cfg(not(unix))]
  return if s.ends_with(['/', '\\']) {
    InternedPath::from(path.components().collect::<PathBuf>())
  } else {
    path.clone()
  };
  #[cfg(unix)]
  {
    if !s.ends_with('/') {
      return path.clone();
    }
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
      InternedPath::from("/")
    } else {
      InternedPath::from(trimmed)
    }
  }
}

pub(crate) fn os_dir_path(path: &Path) -> Cow<'_, Path> {
  #[cfg(windows)]
  return Cow::Owned(path.components().collect());
  #[cfg(not(windows))]
  Cow::Borrowed(path)
}

pub(crate) fn owner_path(path: &InternedPath) -> Option<InternedPath> {
  path
    .parent()
    .map(|parent| normalize_dir_path(&InternedPath::from(parent)))
}

/// Caller-supplied logical path (absolutized, preserving symlink spellings and
/// trailing slashes).
///
/// Intentionally does **not** implement `Borrow<InternedPath>` so it cannot be
/// passed where a physical `TargetPath` lookup is expected.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub(crate) struct LogicalPath(InternedPath);

impl LogicalPath {
  pub(crate) fn new(path: InternedPath) -> Self {
    Self(path)
  }

  pub(crate) fn as_interned(&self) -> &InternedPath {
    &self.0
  }

  pub(crate) fn into_interned(self) -> InternedPath {
    self.0
  }

  pub(crate) fn as_path(&self) -> &Path {
    self.0.as_path()
  }

  pub(crate) fn as_str(&self) -> &str {
    self.0.as_str()
  }

  /// Zero-cost borrowed view for unaliased paths (e.g. `follow_symlinks = false`
  /// or when symlink resolution returns the logical path itself).
  pub(crate) fn as_direct_target(&self) -> TargetRef<'_> {
    TargetRef(&self.0)
  }

  pub(crate) fn normalized_dir(&self) -> InternedPath {
    normalize_dir_path(&self.0)
  }
}

/// Physical filesystem path watched on disk (real target or symlink hop).
///
/// Implements `Borrow<InternedPath>` so disk/scan paths (`&InternedPath`) can
/// query `TargetPathMap` without cloning, while `LogicalPath` remains rejected
/// at compile time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub(crate) struct TargetPath(InternedPath);

impl TargetPath {
  pub(crate) fn new(path: InternedPath) -> Self {
    Self(path)
  }

  pub(crate) fn as_ref(&self) -> TargetRef<'_> {
    TargetRef(&self.0)
  }

  pub(crate) fn as_interned(&self) -> &InternedPath {
    &self.0
  }

  pub(crate) fn into_interned(self) -> InternedPath {
    self.0
  }

  pub(crate) fn same_spelling_as(&self, logical: &LogicalPath) -> bool {
    self.0 == logical.0
  }
}

impl Borrow<InternedPath> for TargetPath {
  fn borrow(&self) -> &InternedPath {
    &self.0
  }
}

/// Zero-cost borrowed view of a physical [`TargetPath`] (real target or symlink hop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TargetRef<'a>(&'a InternedPath);

impl<'a> TargetRef<'a> {
  #[cfg(feature = "testing")]
  pub(crate) fn from_interned(path: &'a InternedPath) -> Self {
    Self(path)
  }

  pub(crate) fn as_interned(self) -> &'a InternedPath {
    self.0
  }

  pub(crate) fn to_owned(self) -> TargetPath {
    TargetPath(self.0.clone())
  }

  pub(crate) fn normalized_dir(self) -> TargetPath {
    TargetPath(normalize_dir_path(self.0))
  }
}

pub(crate) type LogicalPathMap<V> = HashMap<LogicalPath, V, BuildHasherDefault<IdentityHasher>>;
pub(crate) type TargetPathMap<V> = HashMap<TargetPath, V, BuildHasherDefault<IdentityHasher>>;
pub(crate) type TargetPathSet = HashSet<TargetPath, BuildHasherDefault<IdentityHasher>>;
