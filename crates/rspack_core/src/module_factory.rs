use std::{fmt::Debug, sync::Arc};

use rspack_error::{Diagnostic, Result};
use rspack_fs::ReadableFileSystem;
use rspack_paths::{InternedPath, InternedPathSet};

use crate::{
  BoxModule, BuildContext, CompilationId, CompilerId, CompilerOptions, Context, DependencyRef,
  ModuleIdentifier, ModuleLayer, Resolve, ResolverFactory, SharedPluginDriver,
};

#[derive(Debug)]
pub struct ModuleFactoryCreateData {
  pub build_context: Arc<BuildContext>,
  pub resolve_options: Option<Arc<Resolve>>,
  pub request: String,
  pub context: Context,
  pub dependencies: Vec<DependencyRef>,
  pub issuer: Option<Arc<str>>,
  pub issuer_identifier: Option<ModuleIdentifier>,
  pub issuer_layer: Option<ModuleLayer>,

  pub file_dependencies: InternedPathSet,
  pub context_dependencies: InternedPathSet,
  pub missing_dependencies: InternedPathSet,
  pub diagnostics: Vec<Diagnostic>,
  /// An issuer-sensitive rule or callback invalidates cross-importer reuse.
  pub(crate) reusable: bool,
}

impl ModuleFactoryCreateData {
  /// Creates factory inputs from a build context and a non-empty dependency group.
  pub fn new(
    build_context: Arc<BuildContext>,
    resolve_options: Option<Arc<Resolve>>,
    original_module_context: Option<Context>,
    dependencies: Vec<DependencyRef>,
    issuer: Option<Arc<str>>,
    issuer_identifier: Option<ModuleIdentifier>,
    issuer_layer: Option<ModuleLayer>,
  ) -> Self {
    let dependency = &dependencies[0];
    let context = dependency
      .get_context()
      .filter(|ctx| !ctx.is_empty())
      .cloned()
      .or_else(|| original_module_context.filter(|ctx| !ctx.is_empty()))
      .unwrap_or_else(|| build_context.compiler_options.context.clone());
    let issuer_layer = dependency.get_layer().or(issuer_layer.as_ref()).cloned();
    let request = dependency
      .as_module_dependency()
      .map(|dependency| dependency.request().to_string())
      .or_else(|| {
        dependency
          .as_context_dependency()
          .map(|dependency| dependency.request().to_string())
      })
      .unwrap_or_default();

    Self {
      build_context,
      resolve_options,
      request,
      context,
      dependencies,
      issuer,
      issuer_identifier,
      issuer_layer,
      file_dependencies: Default::default(),
      context_dependencies: Default::default(),
      missing_dependencies: Default::default(),
      diagnostics: Default::default(),
      reusable: false,
    }
  }

  pub fn compiler_id(&self) -> CompilerId {
    self.build_context.compiler_id()
  }

  pub fn compilation_id(&self) -> CompilationId {
    self.build_context.compilation_id()
  }

  pub fn compiler_options(&self) -> &Arc<CompilerOptions> {
    self.build_context.compiler_options()
  }

  pub fn resolver_factory(&self) -> &Arc<ResolverFactory> {
    self.build_context.resolver_factory()
  }

  pub fn plugin_driver(&self) -> &SharedPluginDriver {
    self.build_context.plugin_driver()
  }

  pub fn fs(&self) -> &Arc<dyn ReadableFileSystem> {
    self.build_context.fs()
  }

  pub fn add_file_dependencies<F: Into<InternedPath>>(
    &mut self,
    files: impl IntoIterator<Item = F>,
  ) {
    self
      .file_dependencies
      .extend(files.into_iter().map(Into::into));
  }

  pub fn add_missing_dependencies<F: Into<InternedPath>>(
    &mut self,
    missing: impl IntoIterator<Item = F>,
  ) {
    self
      .missing_dependencies
      .extend(missing.into_iter().map(Into::into));
  }
}

#[derive(Debug, Default)]
pub struct ModuleFactoryResult {
  pub module: Option<BoxModule>,
}

impl ModuleFactoryResult {
  pub fn new_with_module(module: BoxModule) -> Self {
    Self {
      module: Some(module),
    }
  }
}

#[async_trait::async_trait]
pub trait ModuleFactory: Debug + Sync + Send {
  fn can_reuse_esm_imports(&self) -> bool {
    false
  }

  async fn create(&self, data: &mut ModuleFactoryCreateData) -> Result<ModuleFactoryResult>;
}
