use std::{
  borrow::{Borrow, Cow},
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
use rspack_paths::{InternedPath, Utf8PathExt, hash_path};
use rustc_hash::FxHasher;
use tokio::sync::OnceCell as OnceLock;

use crate::{
  FileMetadata, FileSystem, JSONError, ResolveError, ResolveOptions, TsConfig,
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
  /// Lazily loaded package maps of [ResolveOptions::package_map].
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
    if let Some(cache_entry) = self.paths.get((hash, path).borrow() as &dyn CacheKey) {
      return cache_entry.key().clone();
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
    let target = cached.realpath(self.fs.as_ref()).await.ok()?;
    (!path_eq(target, path.as_path())).then(|| target.into())
  }

  pub async fn missing_dependency_target(&self, path: &InternedPath) -> Option<InternedPath> {
    // Do not stat an absent leaf again. Its parent can itself have a missing suffix.
    let parent = self.value(path.parent()?);
    let target = parent.realpath(self.fs.as_ref()).await.ok()?;
    if path_eq(target, parent.path()) {
      return None;
    }
    Some(target.join_child(path.file_name()?).into())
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

impl<'a> Borrow<dyn CacheKey + 'a> for CachedPath {
  fn borrow(&self) -> &(dyn CacheKey + 'a) {
    self
  }
}

impl AsRef<CachedPathImpl> for CachedPath {
  fn as_ref(&self) -> &CachedPathImpl {
    self.0.as_ref()
  }
}

impl CacheKey for CachedPath {
  fn tuple(&self) -> (u64, &Utf8Path) {
    (self.hash, &self.path)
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
  fn metadata(&self) -> Option<FileMetadata> {
    match self {
      Self::Found { metadata, .. } => Some(*metadata),
      Self::Missing | Self::DanglingSymlink => None,
    }
  }
}

pub struct CachedPathImpl {
  hash: u64,
  path: Box<Utf8Path>,
  parent: Option<CachedPath>,
  meta: OnceLock<CachedMetadata>,
  canonicalized: OnceLock<Option<Utf8PathBuf>>,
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

  pub async fn is_file(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    if let Some(meta) = self.meta(fs).await.metadata() {
      ctx.add_file_dependency(self);
      meta.is_file
    } else {
      ctx.add_missing_dependency(self);
      false
    }
  }

  pub async fn is_dir(&self, fs: &(dyn FileSystem + Send + Sync), ctx: &mut Ctx) -> bool {
    self.meta(fs).await.metadata().map_or_else(
      || {
        ctx.add_missing_dependency(self);
        false
      },
      |meta| meta.is_dir,
    )
  }

  pub async fn realpath<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> io::Result<&'a Utf8Path> {
    // Cache hit: avoid the heap-allocated `Box::pin` for the cache-miss state machine
    // by returning before delegating to the boxed recursive helper.
    if let Some(cached) = self.canonicalized.get() {
      return Ok(cached.as_deref().unwrap_or(&self.path));
    }
    self.realpath_uncached(fs).await
  }

  fn realpath_uncached<'a>(
    &'a self,
    fs: &'a (dyn FileSystem + Send + Sync),
  ) -> BoxFuture<'a, io::Result<&'a Utf8Path>> {
    Box::pin(async move {
      self
        .canonicalized
        .get_or_try_init(|| async move {
          let is_symlink = match self.meta(fs).await {
            CachedMetadata::Found { metadata, .. } => metadata.is_symlink,
            CachedMetadata::Missing => false,
            CachedMetadata::DanglingSymlink => true,
          };
          if is_symlink {
            return fs.canonicalize(&self.path).await.map(Some);
          }
          if let Some(parent) = self.parent() {
            let mut real_path = parent.realpath(fs).await?.to_path_buf();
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
        .map(|r| r.as_deref().unwrap_or(&self.path))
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
        // Replay ctx tracking from the cold path: module_directory -> is_dir calls
        // ctx.add_missing_dependency when node_modules doesn't exist on disk.
        if ctx.missing_dependencies.is_some() {
          ctx.add_missing_dependency(self.path.join_child("node_modules"));
        }
        None
      }
    }
  }

  /// Find package.json of a path by traversing parent directories.
  ///
  /// # Errors
  ///
  /// * [ResolveError::JSON]
  #[cfg_attr(feature="enable_instrument", tracing::instrument(level=tracing::Level::DEBUG, skip_all, fields(path = %self.path)))]
  pub async fn find_package_json(
    &self,
    fs: &(dyn FileSystem + Send + Sync),
    options: &ResolveOptions,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    let mut cache_value = self;
    // Go up directories when the querying path is not a directory
    while !cache_value.is_dir(fs, ctx).await {
      if let Some(cv) = &cache_value.parent {
        cache_value = cv.as_ref();
      } else {
        break;
      }
    }
    let mut cache_value = Some(cache_value);
    while let Some(cv) = cache_value {
      if let Some(package_json) = cv.package_json(fs, options, ctx).await? {
        return Ok(Some(package_json));
      }
      cache_value = cv.parent.as_deref();
    }
    Ok(None)
  }

  /// Get package.json of the given path.
  ///
  /// # Errors
  ///
  /// * [ResolveError::JSON]
  #[cfg_attr(feature="enable_instrument", tracing::instrument(level=tracing::Level::DEBUG, skip_all, fields(path = %self.path)))]
  pub async fn package_json(
    &self,
    fs: &(dyn FileSystem + Send + Sync),
    options: &ResolveOptions,
    ctx: &mut Ctx,
  ) -> Result<Option<&Arc<PackageJson>>, ResolveError> {
    let cache = self.package_json.get_or_init(Box::default);
    let package = if options.symlinks {
      &cache.resolved
    } else {
      &cache.logical
    };
    let dep_path = || {
      cache
        .dep_path
        .get_or_init(|| self.path.join_child("package.json").into())
        .clone()
    };
    if let Some(pkg) = package.get() {
      // Preserve ctx dependency tracking on cache hit.
      match pkg {
        Some(package_json) => ctx.add_file_dependency(&package_json.path),
        None => {
          if ctx.missing_dependencies.is_some() {
            ctx.add_missing_dependency(dep_path());
          }
        }
      }
      return Ok(pkg.as_ref());
    }
    // Change to `std::sync::OnceLock::get_or_try_init` when it is stable.
    let result = package
      .get_or_try_init(|| async {
        let package_json_path = self.path.join_child("package.json");
        let Ok(package_json_string) = fs.read(&package_json_path).await else {
          return Ok(None);
        };
        let real_path = if options.symlinks {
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
    match &result {
      Ok(Some(package_json)) => {
        ctx.add_file_dependency(&package_json.path);
      }
      Ok(None) => {
        // Avoid an allocation by making this lazy
        if ctx.missing_dependencies.is_some() {
          ctx.add_missing_dependency(dep_path());
        }
      }
      Err(_) => {
        if ctx.file_dependencies.is_some() {
          ctx.add_file_dependency(self.path.join_child("package.json"));
        }
      }
    }
    result
  }
}

/// Memoized cache key, code adapted from <https://stackoverflow.com/a/50478038>.
trait CacheKey {
  fn tuple(&self) -> (u64, &Utf8Path);
}

impl Hash for dyn CacheKey + '_ {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.tuple().0.hash(state);
  }
}

impl PartialEq for dyn CacheKey + '_ {
  fn eq(&self, other: &Self) -> bool {
    path_eq(self.tuple().1, other.tuple().1)
  }
}

impl Eq for dyn CacheKey + '_ {}

impl CacheKey for (u64, &Utf8Path) {
  fn tuple(&self) -> (u64, &Utf8Path) {
    (self.0, self.1)
  }
}

impl<'a> Borrow<dyn CacheKey + 'a> for (u64, &'a Utf8Path) {
  fn borrow(&self) -> &(dyn CacheKey + 'a) {
    self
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
