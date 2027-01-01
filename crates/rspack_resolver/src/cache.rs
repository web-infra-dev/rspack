use std::{
  borrow::Cow,
  convert::AsRef,
  future::Future,
  hash::{BuildHasherDefault, Hash, Hasher},
  io,
  ops::Deref,
  sync::{Arc, OnceLock, Weak},
};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use dashmap::{DashMap, Entry};
use futures::future::BoxFuture;
use rspack_paths::{InternedPath, Utf8PathExt, hash_path, parent_path};
use rustc_hash::FxHasher;
use tokio::sync::OnceCell;

use crate::{
  FileMetadata, FileSystem, JSONError, ResolveError, ResolverInner, TsConfig,
  context::ResolveContext as Ctx,
  package_json::{PackageJson, off_to_location},
  package_map::PackageMapCache,
};

struct CachedTsConfig {
  config: Arc<TsConfig>,
  dependencies: OnceLock<Arc<[CachedPath]>>,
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
      let config = Arc::clone(&cached.config);
      if ctx.file_dependencies.is_some() {
        let paths = Arc::clone(cached.dependencies.get_or_init(|| {
          config
            .file_dependencies
            .iter()
            .map(|p| self.value(p))
            .collect()
        }));
        drop(cached);
        for path in paths.iter() {
          ctx.add_file_dependency(path, self.fs.as_ref()).await;
        }
      }
      return Ok(config);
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
    if ctx.file_dependencies.is_some() {
      ctx
        .add_file_dependency(&self.value(&tsconfig_path), self.fs.as_ref())
        .await;
    }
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
  Symlink {
    metadata: FileMetadata,
    // Only following a link needs mutual exclusion across an await.
    canonicalizing: Box<tokio::sync::Mutex<()>>,
  },
  Missing,
}

impl CachedMetadata {
  fn metadata(&self) -> Option<FileMetadata> {
    match self {
      Self::Found { metadata, .. } | Self::Symlink { metadata, .. } => Some(*metadata),
      Self::Missing => None,
    }
  }
}

enum Realpath {
  Unchanged,
  // On Windows the returned spelling may differ even for the same dependency.
  #[cfg(not(unix))]
  Normalized(Utf8PathBuf),
  Redirected {
    #[cfg(not(unix))]
    path: Utf8PathBuf,
    dependency: InternedPath,
  },
}

impl Realpath {
  fn dependency(&self) -> Option<&InternedPath> {
    match self {
      Self::Redirected { dependency, .. } => Some(dependency),
      _ => None,
    }
  }

  fn classify(original: &Utf8Path, target: Utf8PathBuf) -> Self {
    if original.as_str() == target.as_str() {
      return Self::Unchanged;
    }
    #[cfg(not(unix))]
    if original == target {
      return Self::Normalized(target);
    }
    Self::Redirected {
      dependency: InternedPath::from(&target),
      #[cfg(not(unix))]
      path: target,
    }
  }

  fn path<'a>(&'a self, original: &'a Utf8Path) -> &'a Utf8Path {
    match self {
      Self::Unchanged => original,
      #[cfg(unix)]
      Self::Redirected { dependency } => dependency.as_path(),
      #[cfg(not(unix))]
      Self::Normalized(path) | Self::Redirected { path, .. } => path,
    }
  }
}

pub struct CachedPathImpl {
  hash: u64,
  path: Box<Utf8Path>,
  interned: OnceLock<InternedPath>,
  parent: Option<CachedPath>,
  meta: OnceCell<CachedMetadata>,
  canonicalized: OnceLock<Realpath>,
  // Keep the child even on a miss so repeated probes reuse its realpath. A weak
  // reference avoids a cycle through the child's parent.
  node_modules: OnceLock<Weak<CachedPathImpl>>,
  package_json: OnceLock<Box<PackageJsonCache>>,
}

// Only directories queried for package.json need these cells. Cloned resolvers share
// paths but the directory stored on a parsed package depends on the symlinks option.
#[derive(Default)]
struct PackageJsonCache {
  logical: OnceCell<Option<Arc<PackageJson>>>,
  resolved: OnceCell<Option<Arc<PackageJson>>>,
  path: OnceLock<Weak<CachedPathImpl>>,
}

impl PackageJsonCache {
  fn cell(&self, symlinks: bool) -> &OnceCell<Option<Arc<PackageJson>>> {
    if symlinks {
      &self.resolved
    } else {
      &self.logical
    }
  }
}

impl CachedPathImpl {
  #[inline]
  pub(super) fn interned(&self) -> &InternedPath {
    self
      .interned
      .get_or_init(|| InternedPath::from_parts(self.hash, &self.path))
  }

  fn new(hash: u64, path: Box<Utf8Path>, parent: Option<CachedPath>) -> Self {
    Self {
      hash,
      path,
      interned: Default::default(),
      parent,
      meta: OnceCell::new(),
      canonicalized: OnceLock::new(),
      node_modules: OnceLock::new(),
      package_json: Default::default(),
    }
  }

  #[inline]
  fn cached_child(
    &self,
    name: &str,
    cache: &Cache,
    slot: &OnceLock<Weak<CachedPathImpl>>,
  ) -> CachedPath {
    if let Some(path) = slot.get().and_then(Weak::upgrade) {
      return CachedPath(path);
    }
    let child = cache.value(&self.path.join_child(name));
    let _ = slot.set(Arc::downgrade(&child.0));
    child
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
          // A dangling link has no target to canonicalize. Its location still follows its parent.
          return CachedMetadata::Missing;
        };
        target.is_symlink = true;
        CachedMetadata::Symlink {
          metadata: target,
          canonicalizing: Box::default(),
        }
      })
      .await
  }

  pub fn is_missing(&self) -> bool {
    self.meta.get().is_some_and(|m| m.metadata().is_none())
  }

  pub(super) fn record_read_error(&self, error: &io::Error) {
    // A missing read also answers the metadata probe. Other read errors do not.
    if error.kind() == io::ErrorKind::NotFound {
      let _ = self.meta.set(CachedMetadata::Missing);
    }
  }

  #[inline]
  pub(super) async fn dependency_target(
    &self,
    fs: &(dyn FileSystem + Send + Sync),
  ) -> Option<InternedPath> {
    let dependency = self.cached_realpath(fs).await.ok()?.dependency()?;
    // A failed probe ending in `..` must not mark an existing ancestor as missing.
    if self.is_missing() {
      self.path().file_name()?;
    }
    Some(dependency.clone())
  }
}

impl CachedPath {
  pub async fn is_file(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    let meta = match self.meta.get() {
      Some(meta) => meta,
      None => self.meta(fs).await,
    };
    if let Some(metadata) = meta.metadata() {
      ctx.add_file_dependency(self, fs).await;
      metadata.is_file
    } else {
      ctx.add_missing_dependency(self, fs).await;
      false
    }
  }

  pub async fn is_dir(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    if let Some(meta) = self.meta(fs).await.metadata() {
      meta.is_dir
    } else {
      ctx.add_missing_dependency(self, fs).await;
      false
    }
  }
}

impl CachedPathImpl {
  pub async fn realpath<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> io::Result<&'a Utf8Path> {
    Ok(self.cached_realpath(fs).await?.path(&self.path))
  }

  #[inline]
  async fn cached_realpath<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> io::Result<&'a Realpath> {
    if let Some(real) = self.canonicalized.get() {
      return Ok(real);
    }
    if let Some(meta) = self.meta.get()
      && !matches!(meta, CachedMetadata::Symlink { .. })
      && let Some(parent) = self.parent()
      && let Some(resolved) = parent.canonicalized.get()
    {
      return Ok(self.realpath_from_parent(parent, resolved));
    }
    self.realpath_uncached(fs).await
  }

  fn realpath_uncached<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> BoxFuture<'a, io::Result<&'a Realpath>> {
    Box::pin(async move {
      if let CachedMetadata::Symlink { canonicalizing, .. } = self.meta(fs).await {
        let _guard = canonicalizing.lock().await;
        if let Some(real) = self.canonicalized.get() {
          return Ok(real);
        }
        let target = fs.canonicalize(&self.path).await?;
        return Ok(
          self
            .canonicalized
            .get_or_init(|| Realpath::classify(&self.path, target)),
        );
      }
      let Some(parent) = self.parent() else {
        return Ok(self.canonicalized.get_or_init(|| Realpath::Unchanged));
      };
      let resolved = parent.cached_realpath(fs).await?;
      Ok(self.realpath_from_parent(parent, resolved))
    })
  }

  #[inline]
  fn realpath_from_parent(&self, parent: &CachedPath, resolved: &Realpath) -> &Realpath {
    self.canonicalized.get_or_init(|| {
      let directory = resolved.path(parent.path());
      if matches!(resolved, Realpath::Unchanged) && self.is_direct_child(directory) {
        return Realpath::Unchanged;
      }
      let path = match self.path.components().next_back() {
        Some(Utf8Component::Normal(name)) => directory.join_child(name),
        // Apply `..` after resolving the parent, which may itself be a link.
        Some(Utf8Component::ParentDir) => directory.parent().unwrap_or(directory).to_path_buf(),
        _ => directory.to_path_buf(),
      };
      Realpath::classify(&self.path, path)
    })
  }

  // Components discard repeated separators and trailing dots. Reuse the input only
  // when it is already the exact spelling of the parent joined with one child.
  fn is_direct_child(&self, directory: &Utf8Path) -> bool {
    let base = directory.as_str();
    #[cfg(unix)]
    {
      // The cached parent is a byte-exact prefix on Unix.
      let separator = usize::from(!base.is_empty() && base != "/");
      let name = &self.path.as_str().as_bytes()[base.len() + separator..];
      !matches!(name, b"" | b"." | b"..") && memchr::memchr(b'/', name).is_none()
    }
    #[cfg(not(unix))]
    {
      let Some(name) = self.path().file_name() else {
        return false;
      };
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
    let child = self.cached_child("node_modules", cache, &self.node_modules);
    if let Some(metadata) = child.meta.get().and_then(CachedMetadata::metadata) {
      return metadata.is_dir.then_some(child);
    }
    child.is_dir(cache.fs.as_ref(), ctx).await.then_some(child)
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
      let is_dir = match directory.meta.get().and_then(CachedMetadata::metadata) {
        Some(metadata) => metadata.is_dir,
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
          .and_then(|dir| {
            dir
              .package_json
              .get()?
              .cell(resolver.options.symlinks)
              .get()
          })
          .and_then(Option::as_ref),
      );
    }

    let mut misses = 0;
    let mut package = None;
    for dir in dirs {
      package = match dir.cached_package_json(resolver, ctx) {
        Some(pkg) => pkg.as_ref(),
        None => dir.load_package_json(resolver, ctx).await?,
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
  #[inline]
  pub(super) async fn package_json(
    &self,
    resolver: &ResolverInner,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    match self.cached_package_json(resolver, ctx) {
      Some(pkg) => Ok(pkg.as_ref()),
      None => self.load_package_json(resolver, ctx).await,
    }
  }

  #[inline]
  fn cached_package_json(
    &self,
    resolver: &ResolverInner,
    ctx: &mut Ctx,
  ) -> Option<&Option<Arc<PackageJson>>> {
    let cache = self.package_json.get()?;
    let package = cache.cell(resolver.options.symlinks).get()?;
    let symlinks = ctx.symlinks;
    let deps = if package.is_some() {
      &mut ctx.file_dependencies
    } else {
      &mut ctx.missing_dependencies
    };
    if let Some(deps) = deps {
      let path = cache.path.get()?.upgrade()?;
      // A previous lookup may have parsed the manifest without tracking links.
      let target = if symlinks {
        path.canonicalized.get()?.dependency()
      } else {
        None
      };
      if Ctx::record_logical(deps, path.interned())
        && let Some(target) = target
      {
        Ctx::record_target(deps, target.clone());
      }
    }
    Some(package)
  }

  // Keep the manifest reader out of the futures used for cached lookups.
  fn load_package_json<'a, 'path: 'a>(
    &'path self,
    resolver: &'a ResolverInner,
    ctx: &'a mut Ctx,
  ) -> BoxFuture<'a, Result<Option<&'path Arc<PackageJson>>, ResolveError>> {
    Box::pin(async move {
      let result = self.package_json_uncached(resolver).await;
      if ctx.file_dependencies.is_some() {
        let path = self.package_json_path(&resolver.cache);
        let fs = resolver.cache.fs.as_ref();
        if matches!(result, Ok(None)) {
          ctx.add_missing_dependency(&path, fs).await;
        } else {
          // Even a malformed manifest can be fixed on the next build.
          ctx.add_file_dependency(&path, fs).await;
        }
      }
      result
    })
  }

  fn package_json_path(&self, cache: &Cache) -> CachedPath {
    self.cached_child(
      "package.json",
      cache,
      &self.package_json.get_or_init(Box::default).path,
    )
  }

  async fn package_json_uncached(
    &self,
    resolver: &ResolverInner,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    self
      .package_json
      .get_or_init(Box::default)
      .cell(resolver.options.symlinks)
      .get_or_try_init(|| async {
        let fs = resolver.cache.fs.as_ref();
        let manifest = self.package_json_path(&resolver.cache);
        let package_json_string = match fs.read(manifest.path()).await {
          Ok(bytes) => bytes,
          Err(error) => {
            manifest.record_read_error(&error);
            return Ok(None);
          }
        };
        let package_json_path = manifest.to_path_buf();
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
      .map(Option::as_ref)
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
