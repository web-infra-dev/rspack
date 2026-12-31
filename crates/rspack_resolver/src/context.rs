use std::ops::{AsyncFnOnce, Deref, DerefMut};

use rspack_paths::InternedPath;

use crate::{FileSystem, cache::CachedPath, error::ResolveError};

#[derive(Debug, Default, Clone)]
pub struct ResolveContext(ResolveContextImpl);

#[derive(Debug, Default, Clone)]
pub struct ResolveContextImpl {
  pub(crate) last_package: crate::cache::PackageLookup,
  pub fully_specified: bool,

  pub query: Option<String>,

  pub fragment: Option<String>,

  /// Files that were found on file system
  pub file_dependencies: Option<Vec<InternedPath>>,

  /// Files that were not found on file system
  pub missing_dependencies: Option<Vec<InternedPath>>,

  pub(super) symlinks: bool,

  /// The current resolving alias for bailing recursion alias.
  pub resolving_alias: Option<String>,

  /// For avoiding infinite recursion, which will cause stack overflow.
  depth: u8,
}

impl Deref for ResolveContext {
  type Target = ResolveContextImpl;

  fn deref(&self) -> &Self::Target {
    &self.0
  }
}

impl DerefMut for ResolveContext {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.0
  }
}

impl ResolveContext {
  /// Preserve dependency changes from every attempt; commit other state only for `Ok(Some(_))`.
  pub async fn trace_dependencies_only<T>(
    &mut self,
    resolve: impl AsyncFnOnce(&mut Self) -> Result<Option<T>, ResolveError>,
  ) -> Result<Option<T>, ResolveError> {
    let file_dependencies = self.file_dependencies.take();
    let missing_dependencies = self.missing_dependencies.take();
    let mut ctx = self.clone();
    ctx.file_dependencies = file_dependencies;
    ctx.missing_dependencies = missing_dependencies;
    let result = resolve(&mut ctx).await;
    if matches!(result, Ok(Some(_))) {
      *self = ctx;
    } else {
      self.file_dependencies = ctx.file_dependencies.take();
      self.missing_dependencies = ctx.missing_dependencies.take();
    }
    result
  }

  pub fn with_fully_specified(&mut self, yes: bool) {
    self.fully_specified = yes;
  }

  pub fn with_query_fragment(&mut self, query: Option<&str>, fragment: Option<&str>) {
    if let Some(query) = query {
      self.query.replace(query.to_string());
    }
    if let Some(fragment) = fragment {
      self.fragment.replace(fragment.to_string());
    }
  }

  pub fn init_file_dependencies(&mut self) {
    self.file_dependencies.replace(vec![]);
    self.missing_dependencies.replace(vec![]);
  }

  pub fn tracking_dependencies(symlinks: bool) -> Self {
    let mut ctx = Self::default();
    ctx.init_file_dependencies();
    ctx.symlinks = symlinks;
    ctx
  }

  pub fn collect_dependencies(self, context: &mut crate::ResolveContext) {
    if let Some(files) = self.0.file_dependencies {
      context.file_dependencies.extend(files);
    }
    if let Some(missing) = self.0.missing_dependencies {
      context.missing_dependencies.extend(missing);
    }
  }

  pub fn add_file_dependency(
    &mut self,
    path: &CachedPath,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> impl Future<Output = ()> + Send {
    Self::record(self.0.file_dependencies.as_mut(), path, fs, self.0.symlinks)
  }

  pub fn add_missing_dependency(
    &mut self,
    path: &CachedPath,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> impl Future<Output = ()> + Send {
    Self::record(
      self.0.missing_dependencies.as_mut(),
      path,
      fs,
      self.0.symlinks,
    )
  }

  #[inline]
  pub(super) fn record_logical(deps: &mut Vec<InternedPath>, logical: &InternedPath) -> bool {
    if deps.last() == Some(logical) {
      return false;
    }
    deps.push(logical.clone());
    true
  }

  // Keep the logical path last so the next probe can skip the entire pair.
  #[inline]
  pub(super) fn record_target(deps: &mut Vec<InternedPath>, target: InternedPath) {
    deps.insert(deps.len() - 1, target);
  }

  #[inline]
  async fn record(
    deps: Option<&mut Vec<InternedPath>>,
    path: &CachedPath,
    fs: &(dyn FileSystem + Send + Sync),
    symlinks: bool,
  ) {
    let Some(deps) = deps else {
      return;
    };
    if Self::record_logical(deps, path.interned())
      && symlinks
      && let Some(target) = path.dependency_target(fs).await
    {
      Self::record_target(deps, target);
    }
  }

  pub fn with_resolving_alias(&mut self, alias: String) {
    self.resolving_alias = Some(alias);
  }

  pub fn test_for_infinite_recursion(&mut self) -> Result<(), ResolveError> {
    self.depth += 1;
    // 64 should be more than enough for detecting infinite recursion.
    if self.depth > 32 {
      return Err(ResolveError::Recursion);
    }
    Ok(())
  }
}
