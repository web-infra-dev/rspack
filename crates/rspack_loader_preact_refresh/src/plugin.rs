use std::sync::Arc;

use rspack_core::{
  BoxLoader, Context, LoaderRequest, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, Plugin, Resolver,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

use crate::PREACT_REFRESH_LOADER_REQUEST;

#[plugin]
#[derive(Debug)]
pub struct PreactRefreshLoaderPlugin;

impl PreactRefreshLoaderPlugin {
  pub fn new() -> Self {
    Self::new_inner()
  }
}

impl Default for PreactRefreshLoaderPlugin {
  fn default() -> Self {
    Self::new()
  }
}

impl Plugin for PreactRefreshLoaderPlugin {
  fn name(&self) -> &'static str {
    "PreactRefreshLoaderPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_loader
      .tap(resolve_loader::new(self));
    Ok(())
  }
}

#[plugin_hook(NormalModuleFactoryResolveLoader for PreactRefreshLoaderPlugin)]
pub(crate) async fn resolve_loader(
  &self,
  _context: &Context,
  _resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  _data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let loader_request = &l.loader;

  if let Some(request) = LoaderRequest::parse_builtin(loader_request, PREACT_REFRESH_LOADER_REQUEST)
  {
    return Ok(Some(Arc::new(crate::PreactRefreshLoader::new(
      request.query().map(Box::from),
    ))));
  }

  Ok(None)
}
