use std::{
  borrow::Cow,
  sync::{Arc, UniqueArc},
};

use rspack_cacheable::{cacheable, cacheable_dyn, utils::OwnedOrRef};
use rspack_error::{Result, impl_empty_diagnosable_trait};
use rspack_hash::RspackHashDigest;

use crate::{
  BoxDependency, BoxModule, BuildContext, BuildInfo, CodeGenerationResultBuilder, Compilation,
  Context, DependenciesBlock, DependenciesBlockData, FactoryMeta, Module, ModuleBuildResult,
  ModuleBuildResultState, ModuleCodeGenerationContext, ModuleExt, ModuleGraph, ModuleIdentifier,
  ModuleType, RuntimeSpec, SourceType, ValueCacheVersions,
};

#[cacheable]
#[derive(Debug)]
pub struct TempModule {
  id: ModuleIdentifier,
  build_result: ModuleBuildResultState,
}

impl TempModule {
  pub fn transform_from(module: OwnedOrRef<crate::ModuleRef>) -> OwnedOrRef<crate::ModuleRef> {
    let m = module.as_ref();
    let build_result = ModuleBuildResult {
      build_info: BuildInfo {
        dependencies: m.build_info().dependencies.clone(),
        ..Default::default()
      }
      .into(),
      build_meta: m.build_result().freeze_build_meta().clone().into(),
      dependencies_block: DependenciesBlockData::new(
        m.get_dependency_ids()
          .map(|id| BoxDependency::new(super::TempDependency::new(*id))),
        [],
      ),
      ..Default::default()
    };
    build_result.freeze_build_info();
    let module = Self {
      id: m.identifier(),
      build_result: ModuleBuildResultState::new(build_result),
    }
    .boxed();
    OwnedOrRef::Owned(module.finish())
  }
}

impl_empty_diagnosable_trait!(TempModule);

#[cacheable_dyn]
#[async_trait::async_trait]
impl Module for TempModule {
  fn identifier(&self) -> ModuleIdentifier {
    self.id
  }

  fn factory_meta(&self) -> Option<Arc<FactoryMeta>> {
    unreachable!()
  }

  fn set_factory_meta(&self, _factory_meta: FactoryMeta) {
    unreachable!()
  }

  fn build_result(&self) -> &ModuleBuildResultState {
    &self.build_result
  }

  fn build_result_mut(&mut self) -> &mut ModuleBuildResultState {
    &mut self.build_result
  }

  fn source_types(&self, _module_graph: &ModuleGraph) -> &[SourceType] {
    unreachable!()
  }

  fn module_type(&self) -> &ModuleType {
    unreachable!()
  }

  fn size(&self, _source_type: Option<&SourceType>) -> f64 {
    unreachable!()
  }

  fn readable_identifier(&self, _context: &Context) -> Cow<'_, str> {
    unreachable!()
  }

  fn need_build_for_incremental(&self, _value_cache_versions: &ValueCacheVersions) -> bool {
    // return true to make sure this module always rebuild
    true
  }

  async fn code_generation(
    &self,
    _code_generation_context: &mut ModuleCodeGenerationContext,
  ) -> Result<CodeGenerationResultBuilder> {
    unreachable!()
  }

  async fn get_runtime_hash(
    &self,
    _compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) -> Result<RspackHashDigest> {
    unreachable!()
  }

  async fn build(
    self: UniqueArc<Self>,
    _build_context: Arc<BuildContext>,
    _compilation: Option<&Compilation>,
  ) -> Result<BoxModule> {
    Ok(BoxModule::new(self))
  }
}
