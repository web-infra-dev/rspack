use std::borrow::Cow;

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsOption, AsVec},
};
use rspack_core::{
  AsContextDependency, Dependency, DependencyCategory, DependencyCodeGeneration, DependencyId,
  DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType, ExportsInfoArtifact,
  ImportAttributes, ImportPhase, ModuleDependency, ModuleGraphCacheArtifact, ReferencedSpecifier,
  Request, TemplateContext, TemplateReplaceSource, create_dynamic_import_referenced_exports,
  create_exports_object_referenced,
};

use super::create_resource_identifier_string_for_esm_dependency;
use crate::Atom;

// Align with webpack's ImportWeakDependency:
// https://github.com/webpack/webpack/blob/2944286213cf1b3697a1c8dd41ffd3f8ada99448/lib/dependencies/ImportWeakDependency.js
#[cacheable]
#[derive(Debug)]
pub struct ImportWeakDependency {
  id: DependencyId,
  request: Request,
  range: DependencyRange,
  #[cacheable(with=AsOption<AsVec<AsCacheable>>)]
  referenced_specifiers: Option<Vec<ReferencedSpecifier>>,
  attributes: Option<ImportAttributes>,
  phase: ImportPhase,
  optional: bool,
}

impl ImportWeakDependency {
  pub fn new(
    request: Atom,
    range: DependencyRange,
    attributes: Option<ImportAttributes>,
    phase: ImportPhase,
    optional: bool,
  ) -> Self {
    Self {
      request: request.into(),
      range,
      id: DependencyId::new(),
      referenced_specifiers: None,
      attributes,
      phase,
      optional,
    }
  }

  pub fn set_referenced_specifiers(&mut self, referenced_specifiers: Vec<ReferencedSpecifier>) {
    self.referenced_specifiers = Some(referenced_specifiers);
  }
}

#[cacheable_dyn]
impl Dependency for ImportWeakDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn resource_identifier(&self) -> Option<Cow<'_, str>> {
    Some(Cow::Owned(
      create_resource_identifier_string_for_esm_dependency(
        self.request.as_str(),
        self.phase,
        self.attributes.as_ref(),
      ),
    ))
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::DynamicImportWeak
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
    if self.phase.is_source() {
      return create_exports_object_referenced();
    }
    if let Some(referenced_specifiers) = &self.referenced_specifiers {
      let module = module_graph
        .get_module_by_dependency_id(&self.id)
        .expect("should have module");
      let parent_module = module_graph
        .get_parent_module(&self.id)
        .expect("should have parent module");
      let strict = module_graph
        .module_by_identifier(parent_module)
        .expect("should have parent module")
        .get_strict_esm_module();
      let exports_type = module.get_exports_type(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        strict,
      );
      create_dynamic_import_referenced_exports(
        referenced_specifiers,
        exports_type,
        exports_info_artifact,
        exports_info_artifact.get_exports_info_data(&module.identifier()),
      )
    } else {
      create_exports_object_referenced()
    }
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for ImportWeakDependency {
  fn request(&self) -> &Request {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_optional(&self) -> bool {
    self.optional
  }

  fn weak(&self) -> bool {
    true
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ImportWeakDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ImportWeakDependencyTemplate::template_type())
  }
}

impl AsContextDependency for ImportWeakDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ImportWeakDependencyTemplate;

impl ImportWeakDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Custom("ImportWeakDependency")
  }
}

impl DependencyTemplate for ImportWeakDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportWeakDependency>()
      .expect("ImportWeakDependencyTemplate should only be used for ImportWeakDependency");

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
          block,
          &dep.request,
          dep.dependency_type().as_str(),
          true,
          dep.get_phase(),
        ),
      None,
    );
  }
}
