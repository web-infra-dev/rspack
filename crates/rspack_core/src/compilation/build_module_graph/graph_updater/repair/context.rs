use std::sync::Arc;

use rspack_collections::IdentifierMap;
use rspack_fs::{ReadableFileSystem, WritableFileSystem};
use rspack_tasks::CURRENT_COMPILER_CONTEXT;
use rustc_hash::FxHashMap as HashMap;

use super::{BuildModuleGraphArtifact, factorize::ModuleBuildRegistry};
use crate::{
  BuildContext, BuildMeta, Compilation, CompilationId, CompilerId, CompilerOptions,
  CompilerPlatform, DependencyTemplate, DependencyTemplateType, DependencyType,
  ExportsInfoArtifact, ModuleExecutorHandle, ModuleFactory, ResolverFactory, RuntimeTemplate,
  SharedPluginDriver, cache::CompilerCache,
  compilation::build_module_graph::module_build_cache::ModuleBuildCache, incremental::Incremental,
};

#[derive(Debug)]
pub struct TaskContext {
  pub(crate) track_dependency_mutations: bool,
  pub(crate) module_build_registry: Option<Arc<ModuleBuildRegistry>>,
  pub build_context: Arc<BuildContext>,
  pub buildtime_plugin_driver: SharedPluginDriver,
  pub intermediate_fs: Arc<dyn WritableFileSystem>,
  pub output_fs: Arc<dyn WritableFileSystem>,
  pub platform: Arc<CompilerPlatform>,
  pub loader_resolver_factory: Arc<ResolverFactory>,
  pub dependency_factories: HashMap<DependencyType, Arc<dyn ModuleFactory>>,
  pub dependency_templates: HashMap<DependencyTemplateType, Arc<dyn DependencyTemplate>>,
  pub(crate) cache: CompilerCache,
  pub(crate) module_build_cache: Option<ModuleBuildCache>,
  pub(crate) force_build_modules: IdentifierMap<BuildMeta>,

  pub artifact: BuildModuleGraphArtifact,
  pub exports_info_artifact: ExportsInfoArtifact,
}

impl TaskContext {
  pub fn new(
    compilation: &Compilation,
    artifact: BuildModuleGraphArtifact,
    exports_info_artifact: ExportsInfoArtifact,
  ) -> Self {
    let module_executor = compilation
      .module_executor
      .as_ref()
      .and_then(|executor| executor.handle(compilation.compiler_context.clone()));
    Self::new_with_module_executor(
      compilation,
      artifact,
      exports_info_artifact,
      module_executor,
    )
  }

  pub(crate) fn new_with_module_executor(
    compilation: &Compilation,
    artifact: BuildModuleGraphArtifact,
    exports_info_artifact: ExportsInfoArtifact,
    module_executor: Option<ModuleExecutorHandle>,
  ) -> Self {
    Self {
      track_dependency_mutations: compilation.incremental.mutations_writable(),
      module_build_registry: None,
      build_context: Arc::new(BuildContext {
        compiler_id: compilation.compiler_id(),
        compilation_id: compilation.id(),
        compiler_options: compilation.options.clone(),
        hot: compilation.hot,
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
        runtime_names: compilation.runtime_names.clone(),
      }),
      buildtime_plugin_driver: compilation.buildtime_plugin_driver.clone(),
      platform: compilation.platform.clone(),
      loader_resolver_factory: compilation.loader_resolver_factory.clone(),
      dependency_factories: compilation.dependency_factories.clone(),
      dependency_templates: compilation.dependency_templates.clone(),
      intermediate_fs: compilation.intermediate_filesystem.clone(),
      output_fs: compilation.output_filesystem.clone(),
      module_build_cache: artifact.module_build_cache.clone(),
      force_build_modules: Default::default(),
      cache: compilation.cache.clone(),
      artifact,
      exports_info_artifact,
    }
  }
}

impl TaskContext {
  pub fn compiler_id(&self) -> CompilerId {
    self.build_context.compiler_id()
  }

  pub fn compilation_id(&self) -> CompilationId {
    self.build_context.compilation_id()
  }

  pub fn compiler_options(&self) -> &Arc<CompilerOptions> {
    self.build_context.compiler_options()
  }

  pub fn plugin_driver(&self) -> &SharedPluginDriver {
    self.build_context.plugin_driver()
  }

  pub fn resolver_factory(&self) -> &Arc<ResolverFactory> {
    self.build_context.resolver_factory()
  }

  pub fn fs(&self) -> &Arc<dyn ReadableFileSystem> {
    self.build_context.fs()
  }

  // TODO remove it after incremental rebuild cover all stage
  pub fn transform_to_temp_compilation(&mut self) -> Compilation {
    let compiler_context = CURRENT_COMPILER_CONTEXT.get();
    let mut compilation = Compilation::new(
      self.compiler_id(),
      self.compiler_options().clone(),
      self.platform.clone(),
      self.plugin_driver().clone(),
      self.buildtime_plugin_driver.clone(),
      self.resolver_factory().clone(),
      self.loader_resolver_factory.clone(),
      None,
      Incremental::new_cold(self.compiler_options().incremental),
      None,
      Default::default(),
      self.cache.clone(),
      self.build_context.loader_cache.clone(),
      Default::default(),
      Default::default(),
      self.fs().clone(),
      self.intermediate_fs.clone(),
      self.output_fs.clone(),
      false,
      compiler_context,
      self.build_context.runtime_names.clone(),
    );
    compilation.runtime_template =
      RuntimeTemplate::for_module_execution(self.compiler_options().clone());
    compilation.dependency_factories = self.dependency_factories.clone();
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
