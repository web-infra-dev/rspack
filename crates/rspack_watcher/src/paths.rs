use std::{borrow::Cow, collections::HashMap, hash::BuildHasherDefault};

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

  #[allow(dead_code)]
  pub(crate) fn as_path(&self) -> &Path {
    self.0.as_path()
  }

  pub(crate) fn as_str(&self) -> &str {
    self.0.as_str()
  }

  pub(crate) fn normalized_dir(&self) -> InternedPath {
    normalize_dir_path(&self.0)
  }
}

pub(crate) type LogicalPathMap<V> = HashMap<LogicalPath, V, BuildHasherDefault<IdentityHasher>>;
