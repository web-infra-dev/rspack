use std::ops::{AsyncFnOnce, Deref, DerefMut};

use rspack_paths::InternedPath;

use crate::{cache::Cache, error::ResolveError};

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

  pub async fn collect_dependencies(
    self,
    context: &mut crate::ResolveContext,
    cache: &Cache,
    symlinks: bool,
  ) {
    if let Some(files) = self.0.file_dependencies {
      if symlinks {
        for path in &files {
          if let Some(target) = cache.file_dependency_target(path).await {
            context.file_dependencies.insert(target);
          }
        }
      }
      context.file_dependencies.extend(files);
    }
    if let Some(missing) = self.0.missing_dependencies {
      if symlinks {
        for path in &missing {
          if let Some(target) = cache.missing_dependency_target(path).await {
            context.missing_dependencies.insert(target);
          }
        }
      }
      context.missing_dependencies.extend(missing);
    }
  }

  // Accepts anything convertible to `InternedPath`. The conversion (which
  // interns `&Utf8Path` / `Utf8PathBuf` callers, or reuses the precomputed
  // hash for `&CachedPathImpl`) only runs inside the `Some` branch, so
  // `resolve()` calls without a context still pay zero.
  pub fn add_file_dependency<P: Into<InternedPath>>(&mut self, dep: P) {
    if let Some(deps) = &mut self.file_dependencies {
      deps.push(dep.into());
    }
  }

  pub fn add_missing_dependency<P: Into<InternedPath>>(&mut self, dep: P) {
    if let Some(deps) = &mut self.missing_dependencies {
      deps.push(dep.into());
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
