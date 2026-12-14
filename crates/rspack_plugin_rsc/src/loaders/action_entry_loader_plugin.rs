use std::sync::Arc;

use rspack_core::{
  BoxLoader, Context, LoaderRequest, ModuleFactoryCreateData, ModuleRuleUseLoader,
  NormalModuleFactoryResolveLoader, Plugin, Resolver,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

use crate::loaders::action_entry_loader::{ACTION_ENTRY_LOADER_REQUEST, ActionEntryLoader};

#[plugin]
#[derive(Debug)]
pub struct ActionEntryLoaderPlugin;

impl ActionEntryLoaderPlugin {
  pub fn new() -> Self {
    Self::new_inner()
  }
}

impl Default for ActionEntryLoaderPlugin {
  fn default() -> Self {
    Self::new()
  }
}

impl Plugin for ActionEntryLoaderPlugin {
  fn name(&self) -> &'static str {
    "ActionEntryLoaderPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .normal_module_factory_hooks
      .resolve_loader
      .tap(resolve_loader::new(self));
    Ok(())
  }
}

#[plugin_hook(NormalModuleFactoryResolveLoader for ActionEntryLoaderPlugin)]
pub(crate) async fn resolve_loader(
  &self,
  _context: &Context,
  _resolver: &Resolver,
  l: &ModuleRuleUseLoader,
  _data: &mut ModuleFactoryCreateData,
) -> Result<Option<BoxLoader>> {
  let loader_request = &l.loader;
  if let Some(request) = LoaderRequest::parse_builtin(loader_request, ACTION_ENTRY_LOADER_REQUEST) {
    let loader = Arc::new(ActionEntryLoader::new(request.query().map(Box::from)));
    return Ok(Some(loader));
  }
  Ok(None)
}
