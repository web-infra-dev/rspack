use std::sync::{Arc, OnceLock};

use dashmap::mapref::entry::Entry;
use rspack_collections::{IdentifierDashMap, IdentifierMap};
use rspack_fs::{IntermediateFileSystem, WritableFileSystem};
use rspack_tasks::CURRENT_COMPILER_CONTEXT;
use rustc_hash::FxHashMap as HashMap;

use super::BuildModuleGraphArtifact;
use crate::{
  BuildContext, BuildMeta, Compilation, CompilerPlatform, DependencyTemplate,
  DependencyTemplateType, DependencyType, ExportsInfoArtifact, ModuleExecutorHandle, ModuleFactory,
  ModuleIdentifier, ResolverFactory, RuntimeTemplate, SharedPluginDriver, cache::CompilerCache,
  compilation::build_module_graph::module_build_cache::ModuleBuildCache, incremental::Incremental,
  module_graph::ModuleGraph,
};

/// Build ownership is immutable for a fresh graph. Once the writer has
/// seen a repeated import of a fully resolved module, subsequent edges
/// can bypass both the claim lock and lazy dependency checks.
#[derive(Debug, Default)]
pub(crate) struct ModuleRegistry {
  issuers: IdentifierDashMap<Option<ModuleIdentifier>>,
  resolved: [OnceLock<ModuleIdentifier>; 32],
}

pub(super) enum ModuleClaim {
  New,
  Claimed(Option<ModuleIdentifier>),
  Resolved,
}

impl ModuleRegistry {
  fn slot(&self, id: ModuleIdentifier) -> &OnceLock<ModuleIdentifier> {
    &self.resolved[id.precomputed_hash() as usize % self.resolved.len()]
  }

  pub(super) fn remember_resolved(&self, id: ModuleIdentifier) {
    // A collision just leaves the other module on the regular path.
    self.slot(id).get_or_init(|| id);
  }

  pub(super) fn claim(
    &self,
    id: ModuleIdentifier,
    issuer: Option<ModuleIdentifier>,
  ) -> ModuleClaim {
    if self.slot(id).get() == Some(&id) {
      return ModuleClaim::Resolved;
    }
    match self.issuers.entry(id) {
      // Another edge can reach the writer before the one that won the build.
      Entry::Occupied(entry) => ModuleClaim::Claimed(*entry.get()),
      Entry::Vacant(entry) => {
        entry.insert(issuer);
        ModuleClaim::New
      }
    }
  }
}

/// Immutable inputs shared by factorization and build tasks. Only a fresh
/// graph can deduplicate builds without consulting existing graph nodes.
#[derive(Debug)]
pub(crate) struct SharedTaskContext {
  pub build_context: Arc<BuildContext>,
  pub dependency_factories: HashMap<DependencyType, Arc<dyn ModuleFactory>>,
  pub module_build_cache: Option<ModuleBuildCache>,
  pub registry: Option<ModuleRegistry>,
}

#[derive(Debug)]
pub struct TaskContext {
  pub(crate) shared: Arc<SharedTaskContext>,
  pub buildtime_plugin_driver: SharedPluginDriver,
  pub intermediate_fs: Arc<dyn IntermediateFileSystem>,
  pub output_fs: Arc<dyn WritableFileSystem>,
  pub platform: Arc<CompilerPlatform>,
  pub loader_resolver_factory: Arc<ResolverFactory>,
  pub dependency_templates: HashMap<DependencyTemplateType, Arc<dyn DependencyTemplate>>,
  pub(crate) cache: CompilerCache,
  pub(crate) force_build_modules: IdentifierMap<BuildMeta>,

  pub artifact: BuildModuleGraphArtifact,
  pub exports_info_artifact: ExportsInfoArtifact,
}

impl TaskContext {
  pub fn new(
    compilation: &Compilation,
    artifact: BuildModuleGraphArtifact,
    exports_info_artifact: ExportsInfoArtifact,
    force_build_modules: IdentifierMap<BuildMeta>,
  ) -> Self {
    let module_executor = compilation
      .module_executor
      .as_ref()
      .and_then(|executor| executor.handle(compilation.compiler_context.clone()));
    let fresh = force_build_modules.is_empty()
      && artifact
        .module_graph
        .module_graph_modules()
        .next()
        .is_none();
    let mut ctx = Self::new_with_module_executor(
      compilation,
      artifact,
      exports_info_artifact,
      module_executor,
      fresh.then(ModuleRegistry::default),
    );
    ctx.force_build_modules = force_build_modules;
    ctx
  }

  pub(crate) fn new_with_module_executor(
    compilation: &Compilation,
    artifact: BuildModuleGraphArtifact,
    exports_info_artifact: ExportsInfoArtifact,
    module_executor: Option<ModuleExecutorHandle>,
    registry: Option<ModuleRegistry>,
  ) -> Self {
    Self {
      shared: Arc::new(SharedTaskContext {
        dependency_factories: compilation.dependency_factories.clone(),
        module_build_cache: artifact.module_build_cache.clone(),
        registry,
        build_context: Arc::new(BuildContext {
          compiler_id: compilation.compiler_id(),
          compilation_id: compilation.id(),
          compiler_options: compilation.options.clone(),
          loader_cache: compilation.loader_cache(),
          loader_build_dependencies_cache: compilation.loader_build_dependencies_cache(),
          loader_cache_counters: compilation.loader_cache_counters(),
          value_cache_versions: compilation.value_cache_versions.clone(),
          file_system_info: compilation.file_system_info.clone(),
          resolver_factory: compilation.resolver_factory.clone(),
          module_executor,
          runtime_template: RuntimeTemplate::new(compilation.options.clone())
            .create_module_code_template(),
          plugin_driver: compilation.plugin_driver.clone(),
          fs: compilation.input_filesystem.clone(),
        }),
      }),
      buildtime_plugin_driver: compilation.buildtime_plugin_driver.clone(),
      platform: compilation.platform.clone(),
      loader_resolver_factory: compilation.loader_resolver_factory.clone(),
      dependency_templates: compilation.dependency_templates.clone(),
      intermediate_fs: compilation.intermediate_filesystem.clone(),
      output_fs: compilation.output_filesystem.clone(),
      force_build_modules: Default::default(),
      cache: compilation.cache.clone(),
      artifact,
      exports_info_artifact,
    }
  }
}

impl TaskContext {
  // TODO use module graph with make artifact
  pub fn get_module_graph_mut(artifact: &mut BuildModuleGraphArtifact) -> &mut ModuleGraph {
    artifact.get_module_graph_mut()
  }

  // TODO remove it after incremental rebuild cover all stage
  pub fn transform_to_temp_compilation(&mut self) -> Compilation {
    let compiler_context = CURRENT_COMPILER_CONTEXT.get();
    let build_context = &self.shared.build_context;
    let mut compilation = Compilation::new(
      build_context.compiler_id,
      build_context.compiler_options.clone(),
      self.platform.clone(),
      build_context.plugin_driver.clone(),
      self.buildtime_plugin_driver.clone(),
      build_context.resolver_factory.clone(),
      self.loader_resolver_factory.clone(),
      None,
      Incremental::new_cold(build_context.compiler_options.incremental),
      None,
      Default::default(),
      self.cache.clone(),
      build_context.loader_cache.clone(),
      Default::default(),
      Default::default(),
      build_context.fs.clone(),
      self.intermediate_fs.clone(),
      self.output_fs.clone(),
      false,
      compiler_context,
    );
    compilation.runtime_template =
      RuntimeTemplate::for_module_execution(build_context.compiler_options.clone());
    compilation.dependency_factories = self.shared.dependency_factories.clone();
    compilation.dependency_templates = self.dependency_templates.clone();
    std::mem::swap(
      &mut *compilation.build_module_graph_artifact,
      &mut self.artifact,
    );
    std::mem::swap(
      &mut *compilation.exports_info_artifact,
      &mut self.exports_info_artifact,
    );
    compilation
  }

  pub fn recovery_from_temp_compilation(&mut self, mut compilation: Compilation) {
    std::mem::swap(
      &mut *compilation.build_module_graph_artifact,
      &mut self.artifact,
    );
    std::mem::swap(
      &mut *compilation.exports_info_artifact,
      &mut self.exports_info_artifact,
    );
  }
}
