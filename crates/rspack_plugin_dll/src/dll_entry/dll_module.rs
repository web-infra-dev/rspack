use std::{borrow::Cow, sync::Arc};

use async_trait::async_trait;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::{Identifiable, Identifier};
use rspack_core::{
  BoxDependency, BoxModule, BuildContext, BuildInfo, BuildMeta, CodeGenerationResultBuilder,
  Compilation, Context, DependenciesBlock, DependenciesBlockData, EntryDependency,
  FactoryMetaStore, FreezeLock, Module, ModuleArgument, ModuleCodeGenerationContext, ModuleGraph,
  ModuleType, NeedBuildContext, RuntimeGlobals, RuntimeSpec, SourceType, ValueCacheVersions,
  impl_module_meta_info, impl_source_map_config, module_update_hash,
  rspack_sources::{BoxSource, RawStringSource},
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};

use super::dll_entry_dependency::DllEntryDependency;

#[impl_source_map_config]
#[cacheable]
#[derive(Debug)]
pub struct DllModule {
  // TODO: it should be set to EntryDependency.loc
  name: String,

  factory_meta: FactoryMetaStore,

  build_info: FreezeLock<BuildInfo>,

  build_meta: FreezeLock<BuildMeta>,

  dependencies_block: DependenciesBlockData,

  entries: Vec<String>,

  context: Context,
}

impl DllModule {
  pub fn new(dep: &DllEntryDependency) -> Self {
    let DllEntryDependency {
      entries,
      context,
      name,
      ..
    } = dep;

    Self {
      name: name.clone(),
      factory_meta: Default::default(),
      build_info: Default::default(),
      build_meta: Default::default(),
      dependencies_block: Default::default(),
      entries: entries.clone(),
      context: context.clone(),
      source_map_kind: Default::default(),
    }
  }
}

#[cacheable_dyn]
#[async_trait]
impl Module for DllModule {
  impl_module_meta_info!();

  fn module_type(&self) -> &ModuleType {
    &ModuleType::JsDynamic
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::JavaScript]
  }

  fn source(&self) -> Option<&BoxSource> {
    None
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    self.identifier().as_str().into()
  }

  async fn build(
    mut self: Box<Self>,
    _build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    let dependencies = self
      .entries
      .clone()
      .into_iter()
      .map(|entry| EntryDependency::new(entry, self.context.clone(), None, false))
      .map(BoxDependency::new)
      .collect::<Vec<_>>();

    Ok(
      BoxModule::new(self)
        .with_dependencies(dependencies.into_iter().map(Into::into).collect(), vec![]),
    )
  }

  async fn code_generation(
    &self,
    code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    let ModuleCodeGenerationContext {
      runtime_template, ..
    } = code_generation_context;

    let mut code_generation_result = CodeGenerationResultBuilder::default();

    code_generation_result.add(
      SourceType::JavaScript,
      Arc::new(RawStringSource::from(format!(
        "{}.exports = {}",
        runtime_template.render_module_argument(ModuleArgument::Module),
        runtime_template.render_runtime_globals(&RuntimeGlobals::REQUIRE),
      ))),
    );

    Ok(code_generation_result)
  }

  fn need_build_for_incremental(&self, _value_cache_versions: &ValueCacheVersions) -> bool {
    false
  }

  async fn need_build(&self, _context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(self.build_meta.frozen().is_none())
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    12.0
  }

  async fn get_runtime_hash(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    let mut hasher = RspackHasher::from(&compilation.options.output);
    format!("dll module {}", self.name).hash(&mut hasher);

    module_update_hash(self, &mut hasher, compilation, runtime);

    Ok(hasher.digest(&compilation.options.output.hash_digest))
  }
}

impl Identifiable for DllModule {
  fn identifier(&self) -> Identifier {
    format!("dll {}", self.name).as_str().into()
  }
}

impl DependenciesBlock for DllModule {
  fn dependencies_block(&self) -> &DependenciesBlockData {
    &self.dependencies_block
  }
  fn dependencies_block_mut(&mut self) -> &mut DependenciesBlockData {
    &mut self.dependencies_block
  }
}

impl_empty_diagnosable_trait!(DllModule);
