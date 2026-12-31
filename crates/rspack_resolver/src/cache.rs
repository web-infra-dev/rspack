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
use futures::future::{BoxFuture, Either, ready};
use rspack_paths::{InternedPath, Utf8PathExt, hash_path};
use rustc_hash::FxHasher;
use tokio::sync::OnceCell as OnceLock;

use crate::{
  FileMetadata, FileSystem, JSONError, ResolveError, ResolverInner, TsConfig,
  context::ResolveContext as Ctx,
  package_json::{PackageJson, off_to_location},
  package_map::PackageMapCache,
};

struct CachedTsConfig {
  config: Arc<TsConfig>,
  // Intern only when dependency tracking needs to replay this config.
  dependencies: std::sync::OnceLock<Box<[InternedPath]>>,
}

pub struct Cache {
  pub(crate) fs: Box<dyn FileSystem + Send + Sync>,
  paths: DashMap<CachedPath, (), BuildHasherDefault<IdentityHasher>>,
  tsconfigs: DashMap<Utf8PathBuf, CachedTsConfig, BuildHasherDefault<FxHasher>>,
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
    self.value_with_hash(path, hash_path(path))
  }

  fn value_with_hash(&self, path: &Utf8Path, hash: u64) -> CachedPath {
    // CachedPath hashes with IdentityHasher, so the path hash also selects the shard.
    let shard = &self.paths.shards()[self.paths.determine_shard(hash as usize)];
    if let Some((cached, _)) = shard.read().get(hash, |(key, _)| path_eq(key.path(), path)) {
      return cached.clone();
    }
    let parent = path.parent().map(|p| self.value(p));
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

  // Probing a dependency must not turn an unsuccessful candidate into a resolution error.
  pub async fn file_dependency_target(&self, path: &InternedPath) -> Option<InternedPath> {
    let cached = self.value_with_hash(path.as_path(), path.precomputed_hash());
    cached.file_dependency_target(self.fs.as_ref()).await
  }

  pub async fn missing_dependency_target(&self, path: &InternedPath) -> Option<InternedPath> {
    // Do not stat an absent leaf again. Its parent can itself have a missing suffix.
    let parent = self.value(path.parent()?);
    parent.missing_child_target(path, self.fs.as_ref()).await
  }

  pub async fn tsconfig<'a, F, Fut>(
    &self,
    root: bool,
    path: &Utf8Path,
    ctx: &'a mut Ctx,
    callback: F, // callback for modifying tsconfig with `extends`
  ) -> Result<Arc<TsConfig>, ResolveError>
  where
    F: FnOnce(TsConfig, &'a mut Ctx) -> Fut + Send,
    Fut: Send + Future<Output = Result<TsConfig, ResolveError>>,
  {
    // Like TypeScript, resolve the config file against cwd before deriving
    // baseUrl and paths. A relative config must not produce relative resources.
    let path = if path.is_absolute() {
      Cow::Borrowed(path)
    } else {
      Cow::Owned(camino::absolute_utf8(path)?)
    };
    let path = path.as_ref();
    if let Some(cached) = self.tsconfigs.get(path) {
      if ctx.file_dependencies.is_some() {
        let paths = cached.dependencies.get_or_init(|| {
          cached
            .config
            .file_dependencies
            .iter()
            .map(InternedPath::from)
            .collect()
        });
        for path in paths.iter() {
          ctx.add_file_dependency(path);
        }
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
    let mut tsconfig =
      TsConfig::parse(root, &tsconfig_path, &mut tsconfig_string).map_err(|error| {
        ResolveError::from_serde_json_error(
          tsconfig_path.to_path_buf(),
          &error,
          Some(tsconfig_string),
        )
      })?;
    tsconfig = callback(tsconfig, ctx).await?;
    let tsconfig = Arc::new(tsconfig.build());
    self.tsconfigs.insert(
      path.to_path_buf(),
      CachedTsConfig {
        config: Arc::clone(&tsconfig),
        dependencies: Default::default(),
      },
    );
    Ok(tsconfig)
  }
}

#[derive(Clone)]
pub struct CachedPath(Arc<CachedPathImpl>);

impl std::fmt::Debug for CachedPath {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    self.path().fmt(f)
  }
}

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

enum CachedMetadata {
  Found {
    metadata: FileMetadata,
    size_hint: Option<std::num::NonZeroU32>,
  },
  Missing,
  DanglingSymlink,
}

impl CachedMetadata {
  fn is_symlink(&self) -> bool {
    match self {
      Self::Found { metadata, .. } => metadata.is_symlink,
      Self::Missing => false,
      Self::DanglingSymlink => true,
    }
  }

  fn metadata(&self) -> Option<FileMetadata> {
    match self {
      Self::Found { metadata, .. } => Some(*metadata),
      Self::Missing | Self::DanglingSymlink => None,
    }
  }
}

enum Realpath {
  Unchanged,
  // Different separators on Windows can denote the same dependency.
  Normalized(Utf8PathBuf),
  Redirected(Utf8PathBuf),
}

impl Realpath {
  fn classify(original: &Utf8Path, target: Utf8PathBuf) -> Self {
    if original.as_str() == target.as_str() {
      Self::Unchanged
    } else if path_eq(original, &target) {
      Self::Normalized(target)
    } else {
      Self::Redirected(target)
    }
  }

  fn path<'a>(&'a self, original: &'a Utf8Path) -> &'a Utf8Path {
    match self {
      Self::Unchanged => original,
      Self::Normalized(path) | Self::Redirected(path) => path,
    }
  }
}

pub struct CachedPathImpl {
  hash: u64,
  path: Box<Utf8Path>,
  parent: Option<CachedPath>,
  meta: OnceLock<CachedMetadata>,
  canonicalized: OnceLock<Realpath>,
  // Weak breaks the parent <-> node_modules Arc reference cycle while Cache owns the entry.
  node_modules: OnceLock<Option<Weak<CachedPathImpl>>>,
  package_json: std::sync::OnceLock<Box<PackageJsonCache>>,
}

// Only directories queried for package.json need these cells. Cloned resolvers share
// paths but the directory stored on a parsed package depends on the symlinks option.
#[derive(Default)]
struct PackageJsonCache {
  logical: OnceLock<Option<Arc<PackageJson>>>,
  resolved: OnceLock<Option<Arc<PackageJson>>>,
  dep_path: std::sync::OnceLock<InternedPath>,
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
      node_modules: OnceLock::new(),
      package_json: Default::default(),
    }
  }

  fn package_json_cell(&self, symlinks: bool) -> &OnceLock<Option<Arc<PackageJson>>> {
    let cache = self.package_json.get_or_init(Box::default);
    if symlinks {
      &cache.resolved
    } else {
      &cache.logical
    }
  }

  fn package_json_dep_path(&self) -> InternedPath {
    self
      .package_json
      .get_or_init(Box::default)
      .dep_path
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
    match self.meta.get()? {
      CachedMetadata::Found { size_hint, .. } => *size_hint,
      _ => None,
    }
  }

  async fn meta(&self, fs: &(dyn FileSystem + Send + Sync)) -> &CachedMetadata {
    if let Some(m) = self.meta.get() {
      return m;
    }
    self
      .meta
      .get_or_init(|| async {
        let Ok((metadata, size_hint)) = fs.symlink_metadata_with_size(&self.path).await else {
          return CachedMetadata::Missing;
        };
        if !metadata.is_symlink {
          return CachedMetadata::Found {
            metadata,
            size_hint,
          };
        }
        let Ok(mut target) = fs.metadata(&self.path).await else {
          return CachedMetadata::DanglingSymlink;
        };
        target.is_symlink = true;
        CachedMetadata::Found {
          metadata: target,
          size_hint: None,
        }
      })
      .await
  }

  pub fn is_missing(&self) -> bool {
    self.meta.get().is_some_and(|m| m.metadata().is_none())
  }

  pub(super) async fn file_dependency_target(
    &self,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> Option<InternedPath> {
    self.redirected_path(fs).await.map(InternedPath::from)
  }

  pub(super) fn may_redirect(&self) -> bool {
    matches!(
      self.canonicalized.get(),
      None | Some(Realpath::Redirected(_))
    )
  }

  pub(super) async fn missing_child_target(
    &self,
    path: &InternedPath,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> Option<InternedPath> {
    let target = self.redirected_path(fs).await?;
    Some(target.join_child(path.file_name()?).into())
  }

  fn track_missing(&self, ctx: &mut Ctx) {
    if let Some(parent) = self.parent() {
      ctx.add_missing_child(parent, self);
    } else {
      ctx.add_missing_dependency(self);
    }
  }
}

impl CachedPath {
  pub async fn is_file(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    let meta = match self.meta.get() {
      Some(meta) => meta,
      None => self.meta(fs).await,
    };
    if let Some(metadata) = meta.metadata() {
      ctx.add_cached_file(self);
      metadata.is_file
    } else {
      self.track_missing(ctx);
      false
    }
  }

  pub async fn is_dir(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    self.meta(fs).await.metadata().map_or_else(
      || {
        self.track_missing(ctx);
        false
      },
      |meta| meta.is_dir,
    )
  }
}

impl CachedPathImpl {
  async fn redirected_path<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> Option<&'a Utf8Path> {
    match self.cached_realpath(fs).await.ok()? {
      Realpath::Redirected(path) => Some(path),
      _ => None,
    }
  }

  pub async fn realpath<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> io::Result<&'a Utf8Path> {
    Ok(self.cached_realpath(fs).await?.path(&self.path))
  }

  fn cached_realpath<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> impl Future<Output = io::Result<&'a Realpath>> + Send + 'a {
    match self.canonicalized.get() {
      Some(cached) => Either::Left(ready(Ok(cached))),
      None => Either::Right(self.realpath_uncached(fs)),
    }
  }

  fn realpath_uncached<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> BoxFuture<'a, io::Result<&'a Realpath>> {
    Box::pin(self.canonicalized.get_or_try_init(move || async move {
      if self.meta(fs).await.is_symlink() {
        return fs
          .canonicalize(&self.path)
          .await
          .map(|p| Realpath::classify(&self.path, p));
      }
      let Some(parent) = self.parent() else {
        return Ok(Realpath::Unchanged);
      };
      let resolved = parent.cached_realpath(fs).await?;
      let directory = resolved.path(parent.path());
      let path = match self.path.components().next_back() {
        Some(Utf8Component::Normal(name)) => {
          if matches!(resolved, Realpath::Unchanged) && self.is_direct_child(directory, name) {
            return Ok(Realpath::Unchanged);
          }
          directory.join_child(name)
        }
        // Apply `..` after resolving the parent, which may itself be a link.
        Some(Utf8Component::ParentDir) => directory.parent().unwrap_or(directory).to_path_buf(),
        _ => directory.to_path_buf(),
      };
      Ok(Realpath::classify(&self.path, path))
    }))
  }

  // Components discard repeated separators and trailing dots. Only reuse the original
  // spelling if joining this component to its parent would reproduce it exactly.
  fn is_direct_child(&self, directory: &Utf8Path, name: &str) -> bool {
    let base = directory.as_str();
    #[cfg(unix)]
    {
      // Unix cache keys are byte-exact, so the parent and final component already match.
      let separator = usize::from(!base.is_empty() && base != "/");
      self.path.as_str().len() == base.len() + separator + name.len()
    }
    #[cfg(not(unix))]
    {
      let Some(suffix) = self.path.as_str().strip_prefix(base) else {
        return false;
      };
      if base.is_empty() || base.ends_with(std::path::MAIN_SEPARATOR) {
        suffix == name
      } else {
        suffix.strip_prefix(std::path::MAIN_SEPARATOR) == Some(name)
      }
    }
  }
}

impl CachedPath {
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
    let nm = if let Some(nm) = self.node_modules.get() {
      nm
    } else {
      let mut initialized = false;
      let mut resolved = None;
      let nm = self
        .node_modules
        .get_or_init(|| async {
          initialized = true;
          let dir = self.module_directory("node_modules", cache, ctx).await;
          let weak = dir.as_ref().map(|p| Arc::downgrade(&p.0));
          resolved = dir;
          weak
        })
        .await;
      if initialized {
        return resolved;
      }
      nm
    };

    match nm {
      Some(weak) => match weak.upgrade() {
        Some(arc) => Some(CachedPath(arc)),
        None => self.module_directory("node_modules", cache, ctx).await,
      },
      None => {
        // Replay the missing directory probe even when the lookup was cached.
        if ctx.missing_dependencies.is_some() {
          ctx.add_missing_child(self, self.path.join_child("node_modules"));
        }
        None
      }
    }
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
        Some(CachedMetadata::Found { metadata, .. }) => metadata.is_dir,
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
          .and_then(|dir| dir.package_json_cell(resolver.options.symlinks).get())
          .and_then(Option::as_ref),
      );
    }

    let mut misses = 0;
    // Read initialized cells directly without creating a future per ancestor.
    let mut package = None;
    for dir in dirs {
      package = match dir.package_json_cell(resolver.options.symlinks).get() {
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
    match self.package_json_cell(resolver.options.symlinks).get() {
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
      Some(pkg) => ctx.add_file_dependency(&pkg.path),
      None if ctx.missing_dependencies.is_some() => {
        ctx.add_missing_child(self, self.package_json_dep_path())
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
      .package_json_cell(resolver.options.symlinks)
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
