use std::sync::Arc;

use rspack_core::{
  BoxLoader, Context, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, Plugin, ResolveResult, Resolver, Resource,
};
use rspack_error::{Result, SerdeResultToRspackResultExt, error};
use rspack_hook::{plugin, plugin_hook};
use rspack_paths::InternedPath;
use rustc_hash::FxHashMap;
use tokio::sync::RwLock;

use crate::{
  ResolvedSwcNextPlugin, SWC_NEXT_LOADER_REQUEST, SWC_NEXT_SHORT_LOADER_REQUEST,
  SwcNextJsPluginHost, SwcNextLoader, options::SwcNextLoaderOptions,
};

#[plugin]
#[derive(Debug)]
pub struct SwcNextLoaderPlugin {
  plugin_host: Option<Arc<dyn SwcNextJsPluginHost>>,
  cache: RwLock<FxHashMap<(String, String, String), Arc<SwcNextLoader>>>,
}

impl SwcNextLoaderPlugin {
  pub fn new(plugin_host: Option<Arc<dyn SwcNextJsPluginHost>>) -> Self {
    Self::new_inner(plugin_host, RwLock::new(FxHashMap::default()))
  }
}

impl Default for SwcNextLoaderPlugin {
  fn default() -> Self {
    Self::new(None)
  }
}

impl Plugin for SwcNextLoaderPlugin {
  fn name(&self) -> &'static str {
    "SwcNextLoaderPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_loader
      .tap(resolve_loader::new(self));
    Ok(())
  }
}

fn is_swc_next_loader_request(request: &str) -> bool {
  let path = request
    .split_once('?')
    .map_or(request, |(prefix, _)| prefix);
  path == SWC_NEXT_LOADER_REQUEST || path == SWC_NEXT_SHORT_LOADER_REQUEST
}

/// Resolve a JS plugin specifier using Rspack's loader resolver (`resolveLoader`),
/// mirroring `JsLoaderRspackPlugin`'s `resolve_loader` resolution logic.
async fn resolve_plugin_with_loader_resolver(
  context: &Context,
  resolver: &Resolver,
  plugin_request: &str,
  data: &mut ModuleFactoryCreateData,
) -> Result<(ResolvedSwcNextPlugin, InternedPath)> {
  let (result, dependencies) = resolver
    .resolve_with_context(context.as_path(), plugin_request)
    .await;
  data
    .file_dependencies
    .extend(dependencies.file_dependencies);
  data
    .missing_dependencies
    .extend(dependencies.missing_dependencies);

  let resolve_result = result.map_err(|err| {
    error!(
      "Can't resolve swc-next plugin '{}' in '{}': {}",
      plugin_request, context, err
    )
  })?;

  match resolve_result {
    ResolveResult::Resource(Resource {
      path,
      description_data,
      ..
    }) => {
      let build_dep = InternedPath::from(path.as_path());
      let path = path.into_string();
      let module_type = if path.ends_with(".mjs") {
        Some("module".to_owned())
      } else if path.ends_with(".cjs") {
        Some("commonjs".to_owned())
      } else {
        description_data.as_ref().and_then(|data| {
          data
            .get(["type"])
            .and_then(|t| t.as_str().map(str::to_owned))
        })
      };

      #[cfg(windows)]
      let path = if rspack_paths::dos_device_path_prefix_len(&path) == 0 {
        path
      } else {
        rspack_paths::strip_dos_device_path_prefix(&path).into_owned()
      };

      Ok((ResolvedSwcNextPlugin { path, module_type }, build_dep))
    }
    ResolveResult::Ignored => Err(error!(
      "swc-next plugin '{}' in '{}' resolved to an ignored module",
      plugin_request, context
    )),
  }
}

#[plugin_hook(NormalModuleFactoryResolveLoader for SwcNextLoaderPlugin)]
pub(crate) async fn resolve_loader(
  &self,
  context: &Context,
  resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let loader_request = &l.loader;
  if !is_swc_next_loader_request(loader_request) {
    return Ok(None);
  }

  let raw_options = l.options.as_deref().unwrap_or("{}");
  let cache_key = (
    context.as_str().to_owned(),
    loader_request.clone(),
    raw_options.to_owned(),
  );

  if let Some(loader) = self.cache.read().await.get(&cache_key) {
    return Ok(Some(loader.clone()));
  }

  let options: SwcNextLoaderOptions = serde_json::from_str(raw_options)
    .to_rspack_result_with_detail(
      raw_options,
      "failed to parse builtin:swc-next-loader options",
    )?;

  let mut resolved_plugins = Vec::with_capacity(options.plugins.len());
  let mut build_dependencies = Vec::with_capacity(options.plugins.len());

  for plugin_request in &options.plugins {
    let (resolved, build_dep) =
      resolve_plugin_with_loader_resolver(context, resolver, plugin_request, data).await?;
    resolved_plugins.push(resolved);
    build_dependencies.push(build_dep);
  }

  let loader = Arc::new(SwcNextLoader::new(
    loader_request.as_str().into(),
    options,
    resolved_plugins,
    build_dependencies,
    self.plugin_host.clone(),
  ));

  self.cache.write().await.insert(cache_key, loader.clone());
  Ok(Some(loader))
}
