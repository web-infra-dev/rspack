use std::{
  ops::{AsyncFnOnce, Deref, DerefMut},
  sync::Arc,
};

use rspack_paths::InternedPath;

use crate::{
  cache::{Cache, CachedPath, MissingRead, MissingTarget},
  error::ResolveError,
};

#[derive(Debug, Default, Clone)]
pub struct ResolveContext(ResolveContextImpl);

#[derive(Debug, Clone)]
enum PendingLink {
  CachedFile(CachedPath),
  FilePath(InternedPath),
  CachedMissing(CachedPath),
  MissingRead {
    dependency: Arc<MissingRead>,
    parent: Option<CachedPath>,
  },
}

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

  // Only enabled when tracking dependencies with symlink resolution.
  pending_links: Option<Vec<PendingLink>>,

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
    let pending_links = self.pending_links.take();
    let mut ctx = self.clone();
    ctx.pending_links = pending_links;
    ctx.file_dependencies = file_dependencies;
    ctx.missing_dependencies = missing_dependencies;
    let result = resolve(&mut ctx).await;
    if matches!(result, Ok(Some(_))) {
      *self = ctx;
    } else {
      self.pending_links = ctx.pending_links.take();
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
    ctx.pending_links = symlinks.then(Vec::new);
    ctx
  }

  pub async fn collect_dependencies(self, context: &mut crate::ResolveContext, cache: &Cache) {
    if let Some(files) = self.0.file_dependencies {
      context.file_dependencies.extend(files);
    }
    if let Some(missing) = self.0.missing_dependencies {
      context.missing_dependencies.extend(missing);
    }
    let Some(links) = self.0.pending_links else {
      return;
    };
    let fs = cache.fs.as_ref();
    for link in links {
      let (deps, target) = match link {
        PendingLink::CachedFile(file) => (
          &mut context.file_dependencies,
          file.file_dependency_target(fs).await,
        ),
        PendingLink::FilePath(path) => (
          &mut context.file_dependencies,
          cache.file_dependency_target(&path).await,
        ),
        PendingLink::CachedMissing(path) => (
          &mut context.missing_dependencies,
          path.missing_dependency_target(fs).await,
        ),
        PendingLink::MissingRead { dependency, parent } => (
          &mut context.missing_dependencies,
          dependency.resolve(parent.as_ref(), cache).await,
        ),
      };
      if let Some(target) = target {
        deps.insert(target);
      }
    }
  }

  pub fn add_cached_file(&mut self, file: &CachedPath) {
    let Some(files) = &mut self.0.file_dependencies else {
      return;
    };
    if files
      .last()
      .is_some_and(|last| last.as_str() == file.path().as_str())
    {
      return;
    }
    files.push(file.as_ref().into());
    if let Some(links) = &mut self.0.pending_links
      && file.may_redirect()
    {
      links.push(PendingLink::CachedFile(file.clone()));
    }
  }

  pub fn add_cached_missing(&mut self, path: &CachedPath) {
    let Some(missing) = &mut self.0.missing_dependencies else {
      return;
    };
    missing.push(path.as_ref().into());
    if let Some(links) = &mut self.0.pending_links {
      match path.cached_missing_target() {
        MissingTarget::Known(Some(target)) => missing.push(target),
        MissingTarget::Known(None) => {}
        MissingTarget::Pending => links.push(PendingLink::CachedMissing(path.clone())),
      }
    }
  }

  pub fn add_file_dependency<P: Into<InternedPath>>(&mut self, dep: P) {
    if let Some(files) = &mut self.0.file_dependencies {
      let path = dep.into();
      if files.last() != Some(&path) {
        if let Some(links) = &mut self.0.pending_links {
          links.push(PendingLink::FilePath(path.clone()));
        }
        files.push(path);
      }
    }
  }

  pub(crate) fn add_missing_read(
    &mut self,
    dependency: &Arc<MissingRead>,
    parent: Option<&CachedPath>,
  ) {
    let Some(missing) = &mut self.0.missing_dependencies else {
      return;
    };
    missing.push(dependency.path.clone());
    let Some(links) = &mut self.0.pending_links else {
      return;
    };
    match dependency.cached_target(parent) {
      MissingTarget::Known(Some(target)) => missing.push(target),
      MissingTarget::Known(None) => {}
      MissingTarget::Pending => links.push(PendingLink::MissingRead {
        dependency: Arc::clone(dependency),
        parent: parent.cloned(),
      }),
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
