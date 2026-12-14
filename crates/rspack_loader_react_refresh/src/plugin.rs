use std::sync::Arc;

use rspack_core::{
  BoxLoader, Context, LoaderRequest, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, Plugin, Resolver,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

use crate::REACT_REFRESH_LOADER_REQUEST;

#[plugin]
#[derive(Debug)]
pub struct ReactRefreshLoaderPlugin;

impl ReactRefreshLoaderPlugin {
  pub fn new() -> Self {
    Self::new_inner()
  }
}

impl Default for ReactRefreshLoaderPlugin {
  fn default() -> Self {
    Self::new()
  }
}

impl Plugin for ReactRefreshLoaderPlugin {
  fn name(&self) -> &'static str {
    "ReactRefreshLoaderPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_loader
      .tap(resolve_loader::new(self));
    Ok(())
  }
}

#[plugin_hook(NormalModuleFactoryResolveLoader for ReactRefreshLoaderPlugin)]
pub(crate) async fn resolve_loader(
  &self,
  _context: &Context,
  _resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  _data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let loader_request = &l.loader;

  if let Some(request) = LoaderRequest::parse_builtin(loader_request, REACT_REFRESH_LOADER_REQUEST)
  {
    return Ok(Some(Arc::new(crate::ReactRefreshLoader::new(
      request.query().map(Box::from),
    ))));
  }

  Ok(None)
}
