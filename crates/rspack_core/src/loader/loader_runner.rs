use std::sync::Arc;

use rspack_fs::ReadableFileSystem;
pub use rspack_loader_runner::{
  CodeFilter, Content, Loader, LoaderCacheMetadata, LoaderContext, LoaderDependencies,
  LoaderExecutionKind, LoaderFilter, LoaderMetadata, LoaderMetadataList, LoaderRequest,
  run_loaders,
};
use rspack_util::source_map::SourceMapKind;

use crate::{
  BuildContext, CompilationId, CompilerId, CompilerOptions, FileSystemInfo,
  LoaderBuildDependenciesCache, LoaderCache, ModuleExecutorHandle, NormalModule, ResolverFactory,
};

#[derive(Debug)]
pub struct RunnerContext {
  pub build_context: Arc<BuildContext>,
  pub module: Box<NormalModule>,
  pub source_map_kind: SourceMapKind,
}

impl RunnerContext {
  pub fn compiler_id(&self) -> CompilerId {
    self.build_context.compiler_id()
  }

  pub fn compilation_id(&self) -> CompilationId {
    self.build_context.compilation_id()
  }

  pub fn options(&self) -> &Arc<CompilerOptions> {
    self.build_context.compiler_options()
  }

  pub fn fs(&self) -> &Arc<dyn ReadableFileSystem> {
    self.build_context.fs()
  }

  pub fn file_system_info(&self) -> &FileSystemInfo {
    self.build_context.file_system_info()
  }

  pub fn resolver_factory(&self) -> &Arc<ResolverFactory> {
    self.build_context.resolver_factory()
  }

  pub fn module_executor(&self) -> Option<&ModuleExecutorHandle> {
    self.build_context.module_executor()
  }

  pub(crate) fn loader_cache(&self) -> Option<Arc<LoaderCache>> {
    self.build_context.loader_cache()
  }

  pub(crate) fn loader_build_dependencies_cache(&self) -> Option<&LoaderBuildDependenciesCache> {
    self.build_context.loader_build_dependencies_cache()
  }

  pub(crate) fn loader_cache_counters(&self) -> &crate::CacheCounters {
    self.build_context.loader_cache_counters()
  }
}

pub type BoxLoader = Arc<dyn Loader<RunnerContext>>;
