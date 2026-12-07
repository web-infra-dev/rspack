use std::{
  borrow::Cow,
  sync::{Arc, UniqueArc},
};

use async_trait::async_trait;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_collections::Identifier;
use rspack_core::{
  BoxDependency, BoxModule, BuildContext, CodeGenerationResultBuilder, Compilation, Context,
  DependenciesBlockData, EntryDependency, FactoryMetaStore, Module, ModuleArgument,
  ModuleBuildResultState, ModuleCodeGenerationContext, ModuleGraph, ModuleType, NeedBuildContext,
  RuntimeGlobals, RuntimeSpec, SourceType, ValueCacheVersions, impl_module_state,
  module_update_hash, rspack_sources::RawStringSource,
};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};

use super::dll_entry_dependency::DllEntryDependency;

#[cacheable]
#[derive(Debug)]
pub struct DllModule {
  // TODO: it should be set to EntryDependency.loc
  name: String,

  factory_meta: FactoryMetaStore,

  build_result: ModuleBuildResultState,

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
      build_result: Default::default(),
      entries: entries.clone(),
      context: context.clone(),
    }
  }
}

#[cacheable_dyn]
#[async_trait]
impl Module for DllModule {
  impl_module_state!();

  fn identifier(&self) -> Identifier {
    format!("dll {}", self.name).as_str().into()
  }

  fn module_type(&self) -> &ModuleType {
    &ModuleType::JsDynamic
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    &[SourceType::JavaScript]
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    self.identifier().as_str().into()
  }

  async fn build(
    mut self: UniqueArc<Self>,
    _build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    {
      let this = &mut *self;
      let dependencies = this
        .entries
        .iter()
        .cloned()
        .map(|entry| EntryDependency::new(entry, this.context.clone(), None, false))
        .map(BoxDependency::new);

      this.build_result.get_mut().dependencies_block = DependenciesBlockData::new(dependencies, []);
    }
    Ok(BoxModule::new(self))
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

  async fn need_build(&self, context: &NeedBuildContext<'_>) -> Result<bool> {
    Ok(context.force_build)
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

impl_empty_diagnosable_trait!(DllModule);
