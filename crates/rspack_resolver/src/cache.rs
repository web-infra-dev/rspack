use std::{
  borrow::Cow,
  convert::AsRef,
  future::Future,
  hash::{BuildHasherDefault, Hash, Hasher},
  io,
  ops::Deref,
  sync::{Arc, Weak},
};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use dashmap::{DashMap, Entry};
use futures::future::BoxFuture;
use rspack_paths::{InternedPath, Utf8PathExt, hash_path, parent_path};
use rustc_hash::FxHasher;
use tokio::sync::OnceCell as OnceLock;

use crate::{
  FileMetadata, FileSystem, JSONError, ResolveError, ResolverInner, TsConfig, TsconfigReferences,
  context::ResolveContext as Ctx,
  package_json::{PackageJson, off_to_location},
  package_map::PackageMapCache,
};

/// How a cached tsconfig was expanded, which decides whether another load can reuse it.
///
/// A resolver made by `clone_with_options` shares the cache of the original, so
/// the same file can be loaded with different `references` settings.
#[derive(Clone, Copy)]
pub(crate) enum TsconfigScope<'a> {
  /// A tsconfig named by `extends`, loaded without its project references.
  Extended,
  /// A tsconfig named by the `references` of another tsconfig.
  Reference,
  /// The tsconfig of `ResolveOptions::tsconfig`, with the references setting that expanded it.
  Root(&'a TsconfigReferences),
}

#[derive(PartialEq, Eq)]
enum StoredScope {
  Extended,
  Reference,
  Root(TsconfigReferences),
}

impl StoredScope {
  fn matches(&self, scope: TsconfigScope<'_>) -> bool {
    match (self, scope) {
      (Self::Extended, TsconfigScope::Extended) | (Self::Reference, TsconfigScope::Reference) => {
        true
      }
      (Self::Root(stored), TsconfigScope::Root(references)) => stored == references,
      _ => false,
    }
  }
}

impl From<TsconfigScope<'_>> for StoredScope {
  fn from(scope: TsconfigScope<'_>) -> Self {
    match scope {
      TsconfigScope::Extended => Self::Extended,
      TsconfigScope::Reference => Self::Reference,
      TsconfigScope::Root(references) => Self::Root(references.clone()),
    }
  }
}

struct CachedTsConfig {
  scope: StoredScope,
  config: Arc<TsConfig>,
  // Intern only when dependency tracking needs to replay this config.
  dependencies: std::sync::OnceLock<Box<[InternedPath]>>,
}

pub struct Cache {
  pub(crate) fs: Box<dyn FileSystem + Send + Sync>,
  paths: DashMap<CachedPath, (), BuildHasherDefault<IdentityHasher>>,
  tsconfigs: DashMap<Utf8PathBuf, Vec<CachedTsConfig>, BuildHasherDefault<FxHasher>>,
  /// Lazily loaded package maps of [crate::ResolveOptions::package_map].
  pub(crate) package_map: PackageMapCache,
}

impl Cache {
  pub fn new(fs: Box<dyn FileSystem + Send + Sync>) -> Self {
    Self {
      fs,
      paths: DashMap::default(),
      tsconfigs: DashMap::default(),
      package_map: PackageMapCache::default(),
    }
  }

  pub fn clear(&self) {
    self.paths.clear();
    self.tsconfigs.clear();
    self.package_map.clear();
  }

  pub fn value(&self, path: &Utf8Path) -> CachedPath {
    let hash = hash_path(path);
    // CachedPath hashes with IdentityHasher, so the path hash also selects the shard.
    let shard = &self.paths.shards()[self.paths.determine_shard(hash as usize)];
    if let Some((cached, _)) = shard.read().get(hash, |(key, _)| path_eq(key.path(), path)) {
      return cached.clone();
    }
    let parent = parent_path(path).map(|p| self.value(p));
    let data = CachedPath(Arc::new(CachedPathImpl::new(
      hash,
      path.to_path_buf().into_boxed_path(),
      parent,
    )));
    match self.paths.entry(data) {
      Entry::Occupied(entry) => entry.key().clone(),
      Entry::Vacant(entry) => {
        let cached = entry.key().clone();
        entry.insert(());
        cached
      }
    }
  }

  pub(crate) async fn tsconfig<'a, F, Fut>(
    &self,
    root: bool,
    scope: TsconfigScope<'_>,
    path: &Utf8Path,
    ctx: &'a mut Ctx,
    callback: F, // callback for modifying tsconfig with `extends`; returns `(tsconfig, cacheable)`
  ) -> Result<Arc<TsConfig>, ResolveError>
  where
    F: FnOnce(TsConfig, &'a mut Ctx) -> Fut + Send,
    Fut: Send + Future<Output = Result<(TsConfig, bool), ResolveError>>,
  {
    // Like TypeScript, resolve the config file against cwd before deriving
    // baseUrl and paths. A relative config must not produce relative resources.
    let path = if path.is_absolute() {
      Cow::Borrowed(path)
    } else {
      Cow::Owned(camino::absolute_utf8(path)?)
    };
    let path = path.as_ref();
    if let Some(entries) = self.tsconfigs.get(path)
      && let Some(cached) = entries.iter().find(|entry| entry.scope.matches(scope))
    {
      if let Some(deps) = &mut ctx.file_dependencies {
        let paths = cached.dependencies.get_or_init(|| {
          cached
            .config
            .file_dependencies
            .iter()
            .map(InternedPath::from)
            .collect()
        });
        deps.extend_from_slice(paths);
      }
      return Ok(Arc::clone(&cached.config));
    }
    let meta = self.fs.metadata(path).await.ok();
    let tsconfig_path = if meta.is_some_and(|m| m.is_file) {
      Cow::Borrowed(path)
    } else if meta.is_some_and(|m| m.is_dir) {
      Cow::Owned(path.join("tsconfig.json"))
    } else {
      let mut string = path.as_str().to_string();
      string.push_str(".json");
      Cow::Owned(Utf8PathBuf::from(string))
    };
    let mut tsconfig_string = self
      .fs
      .read_to_string(&tsconfig_path)
      .await
      .map_err(|_| ResolveError::TsconfigNotFound(path.to_path_buf()))?;
    ctx.add_file_dependency(tsconfig_path.as_ref());
    let tsconfig =
      TsConfig::parse(root, &tsconfig_path, &mut tsconfig_string).map_err(|error| {
        ResolveError::from_serde_json_error(
          tsconfig_path.to_path_buf(),
          &error,
          Some(tsconfig_string),
        )
      })?;
    let (tsconfig, cacheable) = callback(tsconfig, ctx).await?;
    let tsconfig = Arc::new(tsconfig.build());
    if cacheable {
      let mut entries = self.tsconfigs.entry(path.to_path_buf()).or_default();
      if !entries.iter().any(|entry| entry.scope.matches(scope)) {
        entries.push(CachedTsConfig {
          scope: scope.into(),
          config: Arc::clone(&tsconfig),
          dependencies: Default::default(),
        });
      }
    }
    Ok(tsconfig)
  }
}

#[derive(Clone)]
pub struct CachedPath(Arc<CachedPathImpl>);

impl Hash for CachedPath {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.0.hash.hash(state);
  }
}

/// Mirrors [`hash_path`]'s per-platform semantics while avoiding `Utf8Path::eq`'s unconditional
/// component walk on identical strings: byte-wise on Unix, `memcmp` fast path + component equality
/// on Windows so `pack1/foo` and `pack1\foo` stay the same entry.
#[inline]
fn path_eq(a: &Utf8Path, b: &Utf8Path) -> bool {
  #[cfg(unix)]
  {
    a.as_str() == b.as_str()
  }
  #[cfg(not(unix))]
  {
    a.as_str() == b.as_str() || a == b
  }
}

impl PartialEq for CachedPath {
  fn eq(&self, other: &Self) -> bool {
    path_eq(&self.0.path, &other.0.path)
  }
}
impl Eq for CachedPath {}

impl Deref for CachedPath {
  type Target = CachedPathImpl;

  fn deref(&self) -> &Self::Target {
    self.0.as_ref()
  }
}

#[cfg(test)]
impl CachedPath {
  pub(crate) fn downgrade(&self) -> Weak<CachedPathImpl> {
    Arc::downgrade(&self.0)
  }
}

impl AsRef<CachedPathImpl> for CachedPath {
  fn as_ref(&self) -> &CachedPathImpl {
    self.0.as_ref()
  }
}

struct CachedMetadata {
  metadata: FileMetadata,
  size_hint: Option<std::num::NonZeroU32>,
}

enum CachedNodeModules {
  // A strong reference would create a cycle through the child's parent.
  Directory(Weak<CachedPathImpl>),
  NotDirectory(std::sync::OnceLock<InternedPath>),
  Missing(std::sync::OnceLock<InternedPath>),
}

pub struct CachedPathImpl {
  hash: u64,
  path: Box<Utf8Path>,
  parent: Option<CachedPath>,
  meta: OnceLock<Option<CachedMetadata>>,
  canonicalized: OnceLock<Option<Utf8PathBuf>>,
  node_modules: std::sync::OnceLock<CachedNodeModules>,
  package_json: OnceLock<Option<Arc<PackageJson>>>,
  /// Memoized `<self.path>/package.json` `InternedPath` for the
  /// `missing_dependencies` push that fires on every `package_json` cache-hit
  /// `None` (~97% of `package_json` calls in dep-tracking workloads).
  package_json_dep_path: std::sync::OnceLock<InternedPath>,
}

impl From<&CachedPathImpl> for InternedPath {
  /// Reuse the cache-side `FxHash` (already computed in `Cache::value`), so interning the
  /// dependency into the `ResolveContext` sink is a lookup with no rehashing, and allocates
  /// nothing at all for a path that has been seen before.
  fn from(cached: &CachedPathImpl) -> Self {
    Self::from_parts(cached.hash, &cached.path)
  }
}

impl CachedPathImpl {
  fn new(hash: u64, path: Box<Utf8Path>, parent: Option<CachedPath>) -> Self {
    Self {
      hash,
      path,
      parent,
      meta: OnceLock::new(),
      canonicalized: OnceLock::new(),
      node_modules: std::sync::OnceLock::new(),
      package_json: OnceLock::new(),
      package_json_dep_path: std::sync::OnceLock::new(),
    }
  }

  /// Without this cache, each `None` cache-hit on `package_json` would
  /// re-`join` + re-allocate the `Arc<Path>` + re-hash on every push.
  fn package_json_dep_path(&self) -> InternedPath {
    self
      .package_json_dep_path
      .get_or_init(|| self.path.join_child("package.json").into())
      .clone()
  }

  pub fn path(&self) -> &Utf8Path {
    &self.path
  }

  pub fn to_path_buf(&self) -> Utf8PathBuf {
    self.path.to_path_buf()
  }

  pub fn parent(&self) -> Option<&CachedPath> {
    self.parent.as_ref()
  }

  pub(crate) fn file_size_hint(&self) -> Option<std::num::NonZeroU32> {
    self.meta.get()?.as_ref()?.size_hint
  }

  async fn meta(&self, fs: &(dyn FileSystem + Send + Sync)) -> Option<FileMetadata> {
    // Skip the Future state-machine + poll on cache hit. `tokio::sync::OnceCell::get`
    // is sync and bypasses constructing the `get_or_init` future entirely.
    if let Some(m) = self.meta.get() {
      return m.as_ref().map(|m| m.metadata);
    }
    self
      .meta
      .get_or_init(|| async {
        let (symlink_meta, size_hint) = fs.symlink_metadata_with_size(&self.path).await.ok()?;
        if symlink_meta.is_symlink {
          let mut target_meta = fs.metadata(&self.path).await.ok()?;
          target_meta.is_symlink = true;
          Some(CachedMetadata {
            metadata: target_meta,
            size_hint: None,
          })
        } else {
          Some(CachedMetadata {
            metadata: symlink_meta,
            size_hint,
          })
        }
      })
      .await
      .as_ref()
      .map(|m| m.metadata)
  }

  pub fn is_missing(&self) -> bool {
    matches!(self.meta.get(), Some(None))
  }

  pub async fn is_file(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    let is_file = match self.meta.get() {
      Some(meta) => meta.as_ref().map(|m| m.metadata.is_file),
      None => self.meta(fs).await.map(|m| m.is_file),
    };
    if let Some(is_file) = is_file {
      ctx.add_file_dependency(self);
      is_file
    } else {
      ctx.add_missing_dependency(self);
      false
    }
  }

  pub async fn is_dir(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    self.meta(fs).await.map_or_else(
      || {
        ctx.add_missing_dependency(self);
        false
      },
      |meta| meta.is_dir,
    )
  }

  pub async fn realpath(&self, fs: &(dyn FileSystem + Send + Sync)) -> io::Result<Utf8PathBuf> {
    // Cache hit: avoid the heap-allocated `Box::pin` for the cache-miss state machine
    // by returning before delegating to the boxed recursive helper.
    if let Some(cached) = self.canonicalized.get() {
      return Ok(cached.clone().unwrap_or_else(|| self.path.to_path_buf()));
    }
    self.realpath_uncached(fs).await
  }

  fn realpath_uncached<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> BoxFuture<'a, io::Result<Utf8PathBuf>> {
    Box::pin(async move {
      self
        .canonicalized
        .get_or_try_init(|| async move {
          let is_symlink = match self.meta(fs).await {
            Some(m) => m.is_symlink,
            None => fs
              .symlink_metadata(&self.path)
              .await
              .is_ok_and(|m| m.is_symlink),
          };
          if is_symlink {
            return fs.canonicalize(&self.path).await.map(Some);
          }
          if let Some(parent) = self.parent() {
            let mut real_path = parent.realpath(fs).await?;
            // Unnormalized paths (e.g. from alias values or absolute specifiers) can
            // end in `..`, where `file_name()` returns `None` and would silently drop
            // the component; POSIX semantics pop it after the parent is resolved.
            match self.path.components().next_back() {
              Some(Utf8Component::Normal(segment)) => real_path.push(segment),
              Some(Utf8Component::ParentDir) => {
                real_path.pop();
              }
              _ => {}
            }
            return Ok(Some(real_path));
          }
          Ok(None)
        })
        .await
        .cloned()
        .map(|r| r.unwrap_or_else(|| self.path.to_path_buf()))
    })
  }

  pub async fn module_directory(
    &self,
    module_name: &str,
    cache: &Cache,
    ctx: &mut Ctx,
  ) -> Option<CachedPath> {
    let cached_path = cache.value(&self.path.join_child(module_name));
    cached_path
      .is_dir(cache.fs.as_ref(), ctx)
      .await
      .then_some(cached_path)
  }

  pub async fn cached_node_modules(&self, cache: &Cache, ctx: &mut Ctx) -> Option<CachedPath> {
    match self.node_modules.get() {
      Some(CachedNodeModules::Directory(weak)) => match weak.upgrade() {
        Some(arc) => Some(CachedPath(arc)),
        None => self.module_directory("node_modules", cache, ctx).await,
      },
      Some(CachedNodeModules::Missing(dep_path)) => {
        if ctx.missing_dependencies.is_some() {
          let path = dep_path.get_or_init(|| self.path.join_child("node_modules").into());
          ctx.add_missing_dependency(path);
        }
        None
      }
      Some(CachedNodeModules::NotDirectory(dep_path)) => {
        if ctx.file_dependencies.is_some() {
          let path = dep_path.get_or_init(|| self.path.join_child("node_modules").into());
          ctx.add_file_dependency(path);
        }
        None
      }
      None => self.lookup_node_modules(cache, ctx).await,
    }
  }

  async fn lookup_node_modules(&self, cache: &Cache, ctx: &mut Ctx) -> Option<CachedPath> {
    // The child path already serializes metadata reads, including concurrent misses.
    let child = cache.value(&self.path.join_child("node_modules"));
    let (entry, dir) = match child.meta(cache.fs.as_ref()).await {
      Some(meta) if meta.is_dir => (
        CachedNodeModules::Directory(Arc::downgrade(&child.0)),
        Some(child),
      ),
      Some(_) => {
        ctx.add_file_dependency(child.as_ref());
        (CachedNodeModules::NotDirectory(Default::default()), None)
      }
      None => {
        ctx.add_missing_dependency(child.as_ref());
        (CachedNodeModules::Missing(Default::default()), None)
      }
    };
    let _ = self.node_modules.set(entry);
    dir
  }
}

/// The most recent completed package lookup in one resolution.
#[derive(Debug, Default, Clone)]
pub(crate) struct PackageLookup {
  directory: Weak<CachedPathImpl>,
  // Number of directories before the nearest manifest, or the full chain on a miss.
  misses: usize,
}

impl CachedPath {
  /// Find package.json of a path by traversing parent directories.
  ///
  /// # Errors
  ///
  /// * [ResolveError::JSON]
  #[cfg_attr(feature="enable_instrument", tracing::instrument(level=tracing::Level::DEBUG, skip_all, fields(path = %self.path)))]
  pub(super) async fn find_package_json(
    &self,
    resolver: &ResolverInner,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    let mut directory = self;
    // Avoid polling is_dir for known paths. Missing candidates still need
    // to be registered even when the package lookup below is a hit.
    loop {
      let is_dir = match directory.meta.get() {
        Some(Some(meta)) => meta.metadata.is_dir,
        _ => directory.is_dir(resolver.cache.fs.as_ref(), ctx).await,
      };
      if is_dir {
        break;
      }
      let Some(parent) = directory.parent() else {
        break;
      };
      directory = parent;
    }

    // The same starting directory has the same parent chain. The previous
    // lookup already recorded both found and missing manifests in this context.
    let mut dirs = std::iter::successors(Some(directory), |dir| dir.parent());
    if std::ptr::eq(ctx.last_package.directory.as_ptr(), directory.as_ref()) {
      // Borrow from the same initialized cell as a normal lookup.
      return Ok(
        dirs
          .nth(ctx.last_package.misses)
          .and_then(|dir| dir.package_json.get())
          .and_then(Option::as_ref),
      );
    }

    let mut misses = 0;
    // Read initialized cells directly without creating a future per ancestor.
    let mut package = None;
    for dir in dirs {
      package = match dir.package_json.get() {
        Some(pkg) => dir.track_package_json(pkg.as_ref(), ctx),
        None => dir.package_json_uncached(resolver, ctx).await?,
      };
      if package.is_some() {
        break;
      }
      misses += 1;
    }

    // Sibling probes check alias fields on each extension. Without dependency
    // tracking, retaining the result costs more than repeating the cached walk.
    if ctx.missing_dependencies.is_some() && !resolver.options.alias_fields.is_empty() {
      ctx.last_package = PackageLookup {
        directory: Arc::downgrade(&directory.0),
        misses,
      };
    }
    Ok(package)
  }
}

impl CachedPathImpl {
  /// Get package.json of the given path.
  ///
  /// # Errors
  ///
  /// * [ResolveError::JSON]
  #[cfg_attr(feature="enable_instrument", tracing::instrument(level=tracing::Level::DEBUG, skip_all, fields(path = %self.path)))]
  pub(super) async fn package_json(
    &self,
    resolver: &ResolverInner,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    match self.package_json.get() {
      Some(pkg) => Ok(self.track_package_json(pkg.as_ref(), ctx)),
      None => self.package_json_uncached(resolver, ctx).await,
    }
  }

  fn track_package_json<'a>(
    &self,
    package: Option<&'a Arc<PackageJson>>,
    ctx: &mut Ctx,
  ) -> Option<&'a Arc<PackageJson>> {
    match package {
      Some(pkg) => {
        // Consecutive probes often visit the same package. Dependencies end up in a set.
        if let Some(files) = &mut ctx.file_dependencies
          && files.last() != Some(&pkg.path)
        {
          files.push(pkg.path.clone());
        }
      }
      None if ctx.missing_dependencies.is_some() => {
        ctx.add_missing_dependency(self.package_json_dep_path())
      }
      None => {}
    }
    package
  }

  async fn package_json_uncached(
    &self,
    resolver: &ResolverInner,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    // Change to `std::sync::OnceLock::get_or_try_init` when it is stable.
    let result = self
      .package_json
      .get_or_try_init(|| async {
        let fs = resolver.cache.fs.as_ref();
        let package_json_path = self.path.join_child("package.json");
        let Ok(package_json_string) = fs.read(&package_json_path).await else {
          return Ok(None);
        };
        let real_path = if resolver.options.symlinks {
          self.realpath(fs).await?.join("package.json")
        } else {
          package_json_path.clone()
        };
        match PackageJson::parse(package_json_path, real_path, package_json_string) {
          Ok(v) => Ok(Some(Arc::new(v))),
          Err(parse_err) => {
            let package_json_path = self.path.join_child("package.json");
            let package_json_string = match fs.read_to_string(&package_json_path).await {
              Ok(c) => c,
              Err(io_err) => {
                return Err(ResolveError::from(io_err));
              }
            };
            let serde_err = serde_json::from_str::<serde_json::Value>(&package_json_string).err();

            if let Some(err) = serde_err {
              Err(ResolveError::from_serde_json_error(
                package_json_path,
                &err,
                Some(package_json_string),
              ))
            } else {
              let (line, column) = off_to_location(&package_json_string, parse_err.index());

              Err(ResolveError::JSON(JSONError {
                path: package_json_path,
                message: parse_err.error().to_string(),
                line,
                column,
                content: Some(package_json_string),
              }))
            }
          }
        }
      })
      .await
      .map(Option::as_ref);

    // https://github.com/webpack/enhanced-resolve/blob/58464fc7cb56673c9aa849e68e6300239601e615/lib/DescriptionFileUtils.js#L68-L82
    match result {
      Ok(package) => Ok(self.track_package_json(package, ctx)),
      Err(err) => {
        if ctx.file_dependencies.is_some() {
          ctx.add_file_dependency(self.path.join_child("package.json"));
        }
        Err(err)
      }
    }
  }
}

/// Since the cache key is memoized, use an identity hasher
/// to avoid double cache.
#[derive(Default)]
struct IdentityHasher(u64);

impl Hasher for IdentityHasher {
  fn write(&mut self, _: &[u8]) {
    unreachable!("Invalid use of IdentityHasher")
  }
  fn write_u64(&mut self, n: u64) {
    self.0 = n;
  }
  fn finish(&self) -> u64 {
    self.0
  }
}
