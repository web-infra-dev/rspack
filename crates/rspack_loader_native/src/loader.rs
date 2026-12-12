use std::{
  borrow::Cow,
  io::Read,
  sync::{Arc, OnceLock, Weak},
};

use parking_lot::{Mutex, RwLock};
use rspack_cacheable::{cacheable, cacheable_dyn, with::Skip};
use rspack_core::{
  BoxLoader, CompilerId, Context, Loader, LoaderContext, Mode, ModuleFactoryCreateData,
  ModuleRuleUseLoader, ResolveDependencies, ResolveResult, Resolver, RunnerContext,
  rspack_sources::SourceMap,
};
use rspack_error::{Error, Result, error};
use rspack_hash::RspackHasher;
use rspack_native_loader_sdk::{Bytes, Input};
use rspack_paths::{InternedPath, Utf8PathBuf};
use rspack_util::{fx_hash::FxHashMap, identifier::split_at_query_mark};
use sha2::{Digest, Sha256};

use super::host::{Image, Instance};

// Resolution is scoped to this compilation's loader resolver. Record its dependencies
// for every importing module, including when it reuses an earlier resolution.
struct ResolvedImage {
  name: String,
  path: InternedPath,
  dependencies: ResolveDependencies,
}

struct Loaded {
  path: InternedPath,
  fingerprint: String,
  image: Arc<Image>,
  instances: Vec<(String, Arc<Instance>)>,
}

// Restored NormalModules carry a serializable descriptor. Reattach it to its current
// compiler, whose plugin owns the registry and its dynamic libraries.
static REGISTRIES: Mutex<Vec<(CompilerId, Weak<Registry>)>> = Mutex::new(Vec::new());

#[derive(Default)]
pub(super) struct Registry {
  compiler: OnceLock<CompilerId>,
  resolutions: RwLock<FxHashMap<Context, Vec<ResolvedImage>>>,
  libraries: Mutex<Vec<Loaded>>,
}
impl std::fmt::Debug for Registry {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("NativeLoaderRegistry")
  }
}

fn file_fingerprint(path: &InternedPath) -> std::io::Result<String> {
  let mut file = std::fs::File::open(path.as_std_path())?;
  let mut hasher = Sha256::new();
  let mut buffer = [0u8; 16 * 1024];
  loop {
    let len = match file.read(&mut buffer) {
      Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
      result => result?,
    };
    if len == 0 {
      return Ok(hex::encode(hasher.finalize()));
    }
    hasher.update(&buffer[..len]);
  }
}

impl Registry {
  pub(super) fn start_compilation(self: &Arc<Self>, id: CompilerId) -> Result<()> {
    self.resolutions.write().clear();
    self.compiler.get_or_init(|| {
      REGISTRIES.lock().push((id, Arc::downgrade(self)));
      id
    });
    // Even a fully cached rebuild must notice that its executable has changed.
    for loaded in self.libraries.lock().iter() {
      let path = &loaded.path;
      let fingerprint =
        file_fingerprint(path).map_err(|e| error!("Cannot read native loader {path}: {e}"))?;
      if fingerprint != loaded.fingerprint {
        return Err(error!(
          "Native loader {path} changed on disk. Restart the compiler to load the new binary."
        ));
      }
    }
    Ok(())
  }

  fn get(&self, path: &InternedPath, options: &str) -> Result<(String, Arc<Instance>)> {
    // Libraries and option sets are configured per loader rule. The large table
    // indexed by module resolution context stays hashed.
    let mut libraries = self.libraries.lock();
    let loaded = match libraries.iter_mut().find(|loaded| loaded.path == *path) {
      Some(loaded) => loaded,
      None => {
        let bytes = std::fs::read(path.as_std_path())
          .map_err(|e| error!("Cannot read native loader {path}: {e}"))?;
        let fingerprint = hex::encode(Sha256::digest(&bytes));
        let image = Image::load(path.as_path(), &bytes, &fingerprint)?;
        libraries.push_mut(Loaded {
          path: path.clone(),
          fingerprint,
          image,
          instances: Vec::new(),
        })
      }
    };
    if let Some((_, instance)) = loaded.instances.iter().find(|(key, _)| key == options) {
      return Ok((loaded.fingerprint.clone(), instance.clone()));
    }
    let instance = Arc::new(Instance::new(loaded.image.clone(), options)?);
    loaded
      .instances
      .push((options.to_owned(), instance.clone()));
    Ok((loaded.fingerprint.clone(), instance))
  }

  async fn resolve_path(
    &self,
    context: &Context,
    resolver: &Resolver,
    name: &str,
    data: &mut ModuleFactoryCreateData,
  ) -> Result<InternedPath> {
    let record = |data: &mut ModuleFactoryCreateData, dependencies: &ResolveDependencies| {
      data
        .file_dependencies
        .extend(dependencies.file_dependencies.iter().cloned());
      data
        .missing_dependencies
        .extend(dependencies.missing_dependencies.iter().cloned());
    };
    if let Some(resolved) = self
      .resolutions
      .read()
      .get(context)
      .and_then(|requests| requests.iter().find(|entry| entry.name == name))
    {
      record(data, &resolved.dependencies);
      return Ok(resolved.path.clone());
    }

    let (result, dependencies) = resolver.resolve_with_context(context.as_path(), name).await;
    record(data, &dependencies);
    let ResolveResult::Resource(resource) =
      result.map_err(|e| error!("Cannot resolve native loader {name}: {e:?}"))?
    else {
      return Err(error!("Native loader {name} resolved to an ignored module"));
    };
    let canonical =
      std::fs::canonicalize(resource.path.as_std_path()).map_err(Error::from_error)?;
    let path = Utf8PathBuf::from_path_buf(canonical)
      .map_err(|_| error!("Native loader path must be UTF-8"))?;
    let path = InternedPath::from(path);
    let mut resolutions = self.resolutions.write();
    let requests = resolutions.entry(context.clone()).or_default();
    // Concurrent misses can resolve the same request before this lock is acquired.
    if !requests.iter().any(|entry| entry.name == name) {
      requests.push(ResolvedImage {
        name: name.to_owned(),
        path: path.clone(),
        dependencies,
      });
    }
    Ok(path)
  }

  pub(super) async fn resolve(
    &self,
    context: &Context,
    resolver: &Resolver,
    request: &str,
    rule: &ModuleRuleUseLoader,
    data: &mut ModuleFactoryCreateData,
  ) -> Result<BoxLoader> {
    let (name, query) = split_at_query_mark(request);
    let path = self.resolve_path(context, resolver, name, data).await?;
    data.file_dependencies.insert(path.clone());
    let options = rule.options.as_deref().unwrap_or("{}");
    let (fingerprint, instance) = self.get(&path, options)?;
    let display = path.as_str();
    #[cfg(windows)]
    let display = rspack_paths::strip_dos_device_path_prefix(display);
    Ok(Arc::new(NativeLoader {
      request: format!("native:{display}{}", query.unwrap_or_default()),
      path,
      fingerprint,
      options: options.to_string(),
      instance: once_cell::sync::OnceCell::from(instance),
    }))
  }
}

impl Drop for Registry {
  fn drop(&mut self) {
    if let Some(id) = self.compiler.get() {
      REGISTRIES.lock().retain(|(key, _)| key != id);
    }
  }
}

#[cacheable]
struct NativeLoader {
  request: String,
  path: InternedPath,
  options: String,
  fingerprint: String,
  #[cacheable(with=Skip)]
  instance: once_cell::sync::OnceCell<Arc<Instance>>,
}

fn mode(mode: Mode) -> u32 {
  match mode {
    Mode::None => 0,
    Mode::Development => 1,
    Mode::Production => 2,
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Loader<RunnerContext> for NativeLoader {
  fn request(&self) -> Cow<'_, str> {
    Cow::Borrowed(&self.request)
  }
  fn build_dependencies(&self) -> &[InternedPath] {
    std::slice::from_ref(&self.path)
  }
  fn cache_version(&self) -> Option<&str> {
    Some(&self.fingerprint)
  }
  fn etag(&self, cx: &RunnerContext, hash: &mut RspackHasher) {
    rspack_hash::rspack_hash_object!(hash, {
      "abi" => rspack_native_loader_sdk::ABI_VERSION,
      "options" => &self.options,
      "mode" => mode(cx.options.mode),
      "map" => cx.source_map_kind.bits(),
    });
  }
  async fn run(&self, cx: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let instance = self.instance.get_or_try_init(|| -> Result<_> {
      let registry = REGISTRIES
        .lock()
        .iter()
        .find(|(id, _)| *id == cx.context.compiler_id)
        .and_then(|(_, registry)| registry.upgrade())
        .ok_or_else(|| error!("Native loader compiler closed"))?;
      let (fingerprint, instance) = registry.get(&self.path, &self.options)?;
      if fingerprint != self.fingerprint {
        return Err(error!(
          "Cached native loader {} has a stale fingerprint",
          self.path
        ));
      }
      Ok(instance)
    })?;
    cx.add_build_dependency(self.path.clone());
    cx.add_file_dependency(self.path.clone());
    let (content, upstream, additional_data) = cx.take_all();
    let source = content
      .ok_or_else(|| error!("Native loader requires UTF-8 source"))?
      .try_into_string()?;
    let filename = cx
      .resource_path()
      .map_or_else(|| cx.resource(), |path| path.as_str());
    let kind = cx.context.source_map_kind;
    let input = Input {
      filename: Bytes::new(filename.as_bytes()),
      source: Bytes::new(source.as_bytes()),
      mode: mode(cx.context.options.mode),
      source_map: if !kind.source_map() {
        0
      } else if kind.cheap() {
        1
      } else {
        2
      },
    };
    let (code, map) = instance.transform(&input, &source, |diagnostic| {
      cx.emit_diagnostic(diagnostic.into())
    })?;
    let code = String::from_utf8(code).map_err(Error::from_error)?;
    let map = if map.is_empty() || input.source_map == 0 {
      None
    } else {
      let outer =
        SourceMap::from_bytes(map).map_err(|e| error!("Invalid native loader source map: {e}"))?;
      if outer.sources().len() > 1 {
        return Err(error!("Native loader maps must describe a single input"));
      }
      Some(match upstream {
        None => outer,
        Some(inner) => {
          let mut result = inner.compose(outer.decoded_mappings(), outer.names().iter().cloned());
          result.set_source_root(inner.source_root().map(|s| s.to_owned().into()));
          result.set_ignore_list(inner.ignore_list().map(|list| Cow::Owned(list.to_vec())));
          result
        }
      })
    };
    cx.finish_with((
      Some(rspack_core::Content::String(code)),
      map,
      additional_data,
    ));
    Ok(())
  }
}
