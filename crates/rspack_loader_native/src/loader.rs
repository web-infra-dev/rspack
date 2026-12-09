use std::{
  borrow::Cow,
  collections::HashMap,
  sync::{Arc, LazyLock, OnceLock, Weak},
};

use parking_lot::Mutex;
use rspack_cacheable::{cacheable, cacheable_dyn, with::Skip};
use rspack_core::{
  BoxLoader, CompilerId, Context, Loader, LoaderContext, Mode, ModuleFactoryCreateData,
  ModuleRuleUseLoader, ResolveResult, Resolver, RunnerContext, rspack_sources::SourceMap,
};
use rspack_error::{Error, Result, error};
use rspack_hash::RspackHasher;
use rspack_native_loader_sdk::{Bytes, Input};
use rspack_paths::{InternedPath, Utf8PathBuf};
use rspack_util::identifier::split_at_query_mark;

use super::host::{Image, Instance};

struct Loaded {
  fingerprint: String,
  image: Arc<Image>,
  instances: HashMap<String, Arc<Instance>>,
}

// Restored NormalModules carry a serializable descriptor. Reattach it to its current
// compiler, whose plugin owns the registry and its dynamic libraries.
static REGISTRIES: LazyLock<Mutex<HashMap<CompilerId, Weak<Registry>>>> =
  LazyLock::new(Default::default);

#[derive(Default)]
pub(super) struct Registry {
  compiler: OnceLock<CompilerId>,
  libraries: Mutex<HashMap<InternedPath, Loaded>>,
}
impl std::fmt::Debug for Registry {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("NativeLoaderRegistry")
  }
}

fn read_image(path: &InternedPath) -> Result<(Vec<u8>, String)> {
  let bytes = std::fs::read(path.as_std_path())
    .map_err(|e| error!("Cannot read native loader {path}: {e}"))?;
  let fingerprint = blake3::hash(&bytes).to_hex().to_string();
  Ok((bytes, fingerprint))
}

impl Registry {
  pub(super) fn start_compilation(self: &Arc<Self>, id: CompilerId) -> Result<()> {
    self.compiler.get_or_init(|| {
      REGISTRIES.lock().insert(id, Arc::downgrade(self));
      id
    });
    // Even a fully cached rebuild must notice that its executable has changed.
    for (path, loaded) in self.libraries.lock().iter() {
      if read_image(path)?.1 != loaded.fingerprint {
        return Err(error!(
          "Native loader {path} changed on disk. Restart the compiler to load the new binary."
        ));
      }
    }
    Ok(())
  }

  fn get(&self, path: &InternedPath, options: &str) -> Result<(String, Arc<Instance>)> {
    use std::collections::hash_map::Entry;
    let mut libraries = self.libraries.lock();
    let loaded = match libraries.entry(path.clone()) {
      Entry::Occupied(entry) => entry.into_mut(),
      Entry::Vacant(entry) => {
        let (bytes, fingerprint) = read_image(path)?;
        let image = Image::load(path.as_path(), &bytes, &fingerprint)?;
        entry.insert(Loaded {
          fingerprint,
          image,
          instances: HashMap::new(),
        })
      }
    };
    if !loaded.instances.contains_key(options) {
      let instance = Instance::new(loaded.image.clone(), options)?;
      loaded
        .instances
        .insert(options.to_string(), Arc::new(instance));
    }
    Ok((
      loaded.fingerprint.clone(),
      loaded.instances[options].clone(),
    ))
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
    let (result, deps) = resolver.resolve_with_context(context.as_path(), name).await;
    data.file_dependencies.extend(deps.file_dependencies);
    data.missing_dependencies.extend(deps.missing_dependencies);
    let ResolveResult::Resource(resource) =
      result.map_err(|e| error!("Cannot resolve native loader {name}: {e:?}"))?
    else {
      return Err(error!("Native loader {name} resolved to an ignored module"));
    };
    let canonical =
      std::fs::canonicalize(resource.path.as_std_path()).map_err(Error::from_error)?;
    let canonical = Utf8PathBuf::from_path_buf(canonical)
      .map_err(|_| error!("Native loader path must be UTF-8"))?;
    let path = InternedPath::from(canonical);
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
      REGISTRIES.lock().remove(id);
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
        .get(&cx.context.compiler_id)
        .and_then(Weak::upgrade)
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
