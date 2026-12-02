//! # FederationModulesPlugin
//!
//! Central hook management system for Module Federation. Provides compilation-specific hooks
//! that allow federation plugins to communicate and share dependency information through
//! a publish-subscribe pattern.

use std::sync::Arc;

use rspack_core::{
  Compilation, CompilationId, CompilationParams, CompilerCompilation, Dependency, Plugin,
  get_or_insert_compilation_hooks, remove_compilation_hooks,
};
use rspack_error::Result;
use rspack_hook::{define_hook, plugin, plugin_hook};
#[cfg(allocative)]
use rspack_util::rspack_allocative;
use tokio::sync::Mutex as TokioMutex;

use super::{
  container_entry_dependency::ContainerEntryDependency,
  federation_runtime_dependency::FederationRuntimeDependency,
};

define_hook!(AddContainerEntryDependencyHook: Series(dependency: &ContainerEntryDependency), intercept = false);
define_hook!(AddFederationRuntimeDependencyHook: Series(dependency: &FederationRuntimeDependency), intercept = false);
define_hook!(AddRemoteDependencyHook: Series(dependency: &dyn Dependency), intercept = false);

#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct FederationModulesPluginCompilationHooks {
  #[cfg_attr(allocative, allocative(skip))]
  pub add_container_entry_dependency: Arc<TokioMutex<AddContainerEntryDependencyHookHook>>,
  #[cfg_attr(allocative, allocative(skip))]
  pub add_federation_runtime_dependency: Arc<TokioMutex<AddFederationRuntimeDependencyHookHook>>,
  #[cfg_attr(allocative, allocative(skip))]
  pub add_remote_dependency: Arc<TokioMutex<AddRemoteDependencyHookHook>>,
}

impl Default for FederationModulesPluginCompilationHooks {
  fn default() -> Self {
    Self {
      add_container_entry_dependency: Arc::new(TokioMutex::new(
        AddContainerEntryDependencyHookHook::default(),
      )),
      add_federation_runtime_dependency: Arc::new(TokioMutex::new(
        AddFederationRuntimeDependencyHookHook::default(),
      )),
      add_remote_dependency: Arc::new(TokioMutex::new(AddRemoteDependencyHookHook::default())),
    }
  }
}

#[plugin]
#[derive(Debug, Default)]
pub struct FederationModulesPlugin;

impl FederationModulesPlugin {
  #[allow(dead_code)]
  pub fn new() -> Self {
    Self::new_inner()
  }

  pub fn get_compilation_hooks(
    compilation: &Compilation,
  ) -> Arc<FederationModulesPluginCompilationHooks> {
    Self::get_compilation_hooks_by_id(compilation.id())
  }

  pub fn get_compilation_hooks_by_id(
    compilation_id: CompilationId,
  ) -> Arc<FederationModulesPluginCompilationHooks> {
    get_or_insert_compilation_hooks::<FederationModulesPluginCompilationHooks>(compilation_id)
  }
}

#[plugin_hook(CompilerCompilation for FederationModulesPlugin)]
async fn compilation(
  &self,
  _compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  Ok(())
}

impl Plugin for FederationModulesPlugin {
  fn name(&self) -> &'static str {
    "rspack.container.FederationModulesPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    remove_compilation_hooks::<FederationModulesPluginCompilationHooks>(id);
  }
}
