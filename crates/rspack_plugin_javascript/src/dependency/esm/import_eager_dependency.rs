use std::sync::Arc;

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsOption, AsPreset, AsVec},
};
use rspack_core::{
  AsContextDependency, Dependency, DependencyCategory, DependencyCodeGeneration,
  DependencyCondition, DependencyId, DependencyRange, DependencyTemplate, DependencyTemplateType,
  DependencyType, ExportsInfoArtifact, ImportAttributes, ImportPhase, ModuleDependency,
  ModuleGraphCacheArtifact, ReferencedSpecifier, ResourceIdentifier, TemplateContext,
  TemplateReplaceSource, UsedByExports,
};

use super::{
  create_resource_identifier_for_esm_dependency,
  import_dependency::{get_import_dependency_inner_graph_condition, get_import_referenced_exports},
};
use crate::Atom;

#[cacheable]
#[derive(Debug)]
pub struct ImportEagerDependency {
  id: DependencyId,
  #[cacheable(with=AsPreset)]
  request: Atom,
  range: DependencyRange,
  #[cacheable(with=AsOption<AsVec<AsCacheable>>)]
  referenced_specifiers: Option<Vec<ReferencedSpecifier>>,
  attributes: Option<ImportAttributes>,
  phase: ImportPhase,
  resource_identifier: ResourceIdentifier,
  used_by_exports: Option<Arc<UsedByExports>>,
}

impl ImportEagerDependency {
  pub fn new(
    request: Atom,
    range: DependencyRange,
    attributes: Option<ImportAttributes>,
    phase: ImportPhase,
  ) -> Self {
    let resource_identifier =
      create_resource_identifier_for_esm_dependency(request.as_str(), phase, attributes.as_ref());
    Self {
      request,
      range,
      id: DependencyId::new(),
      referenced_specifiers: None,
      attributes,
      phase,
      resource_identifier,
      used_by_exports: None,
    }
  }

  pub fn set_referenced_specifiers(&mut self, referenced_specifiers: Vec<ReferencedSpecifier>) {
    self.referenced_specifiers = Some(referenced_specifiers);
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }

  pub(super) fn used_by_exports(&self) -> Option<&UsedByExports> {
    self.used_by_exports.as_deref()
  }
}

#[cacheable_dyn]
impl Dependency for ImportEagerDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn resource_identifier(&self) -> Option<&str> {
    Some(&self.resource_identifier)
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::DynamicImportEager
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    self.attributes.as_ref()
  }

  fn get_phase(&self) -> ImportPhase {
    self.phase
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn get_referenced_exports(
    &self,
    module_graph: &rspack_core::ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<&rspack_core::RuntimeSpec>,
  ) -> Vec<rspack_core::ReferencedExport> {
    get_import_referenced_exports(
      &self.id,
      self.phase,
      self.referenced_specifiers.as_deref(),
      module_graph,
      module_graph_cache,
      exports_info_artifact,
    )
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for ImportEagerDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    get_import_dependency_inner_graph_condition(self.used_by_exports.as_deref())
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ImportEagerDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ImportEagerDependencyTemplate::template_type())
  }
}

impl AsContextDependency for ImportEagerDependency {}

#[derive(Debug, Clone, Default)]
pub struct ImportEagerDependencyTemplate;

impl ImportEagerDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Custom("ImportEagerDependency")
  }
}

impl DependencyTemplate for ImportEagerDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportEagerDependency>()
      .expect("ImportEagerDependencyTemplate should only be used for ImportEagerDependency");

    let module_graph = code_generatable_context.compilation.get_module_graph();
    let block = module_graph.get_parent_block(&dep.id);
    source.replace(
      dep.range.start,
      dep.range.end,
      code_generatable_context
        .runtime_template
        .module_namespace_promise(
          code_generatable_context.compilation,
          code_generatable_context.module.identifier(),
          &dep.id,
          block.as_ref(),
          &dep.request,
          dep.dependency_type().as_str(),
          false,
          dep.get_phase(),
        ),
      None,
    );
  }
}
