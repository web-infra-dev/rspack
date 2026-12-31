use std::sync::OnceLock;

use rspack_paths::{InternedPath, Utf8PathExt};

use super::{Cache, CachedMetadata, CachedPath, Realpath};
use crate::FileSystem;

/// Only unresolved dependencies need to be retained until collection.
pub(crate) enum MissingTarget {
  Pending,
  Known(Option<InternedPath>),
}

impl CachedPath {
  fn missing_target(&self, real: &Realpath) -> Option<InternedPath> {
    let target = real.redirected()?;
    // A failed probe ending in `..` must not mark its existing ancestor as missing.
    self.path().file_name()?;
    Some(target.into())
  }

  #[inline]
  pub(crate) fn cached_missing_target(&self) -> MissingTarget {
    if let Some(real) = self.canonicalized.get() {
      return MissingTarget::Known(self.missing_target(real));
    }
    // No target is needed for an unchanged parent. Avoid creating a realpath
    // for every unsuccessful extension probe in an ordinary directory.
    if self.parent().is_some_and(|parent| parent.may_redirect()) {
      MissingTarget::Pending
    } else {
      MissingTarget::Known(None)
    }
  }

  pub(crate) async fn missing_dependency_target(
    &self,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> Option<InternedPath> {
    // A dangling link cannot be canonicalized. Track its location without caching
    // that location as the target of the link.
    if matches!(self.meta.get(), Some(CachedMetadata::DanglingSymlink)) {
      let parent = self.parent()?.redirected_path(fs).await?;
      return Some(parent.join_child(self.path().file_name()?).into());
    }
    self.missing_target(self.cached_realpath(fs).await.ok()?)
  }
}

// A failed read of package.json or a package map doesn't establish the leaf's metadata.
// Cache its dependency target separately so a read error cannot poison a later stat.
#[derive(Debug)]
pub(crate) struct MissingRead {
  pub path: InternedPath,
  target: OnceLock<Option<InternedPath>>,
}

impl MissingRead {
  pub fn new(path: InternedPath) -> Self {
    Self {
      path,
      target: OnceLock::new(),
    }
  }

  fn target_from(&self, parent: &Realpath) -> Option<InternedPath> {
    self
      .target
      .get_or_init(|| {
        let directory = parent.redirected()?;
        Some(directory.join_child(self.path.file_name()?).into())
      })
      .clone()
  }

  #[inline]
  pub fn cached_target(&self, parent: Option<&CachedPath>) -> MissingTarget {
    if let Some(target) = self.target.get() {
      return MissingTarget::Known(target.clone());
    }
    match parent.and_then(|p| p.canonicalized.get()) {
      Some(real) => MissingTarget::Known(self.target_from(real)),
      None => MissingTarget::Pending,
    }
  }

  pub async fn resolve(&self, parent: Option<&CachedPath>, cache: &Cache) -> Option<InternedPath> {
    if let Some(target) = self.target.get() {
      return target.clone();
    }
    let directory;
    let parent = match parent {
      Some(parent) => parent,
      None => {
        directory = cache.value(self.path.parent()?);
        &directory
      }
    };
    self.target_from(parent.cached_realpath(cache.fs.as_ref()).await.ok()?)
  }
}
