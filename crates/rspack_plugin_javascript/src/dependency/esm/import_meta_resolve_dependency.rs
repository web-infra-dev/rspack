use std::sync::Arc;

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, ConnectionState, Dependency, DependencyCategory, DependencyCodeGeneration,
  DependencyCondition, DependencyConditionFn, DependencyId, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ExportsInfoArtifact, JavascriptParserUrl,
  ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsedByExports,
};

use crate::dependency::{render_url_string_dependency, url_entry_connection_state};

#[cacheable]
#[derive(Debug)]
pub struct ImportMetaResolveDependency {
  pub id: DependencyId,
  pub request: String,
  range: DependencyRange,
  mode: Option<JavascriptParserUrl>,
  optional: bool,
  used_by_exports: Option<Arc<UsedByExports>>,
}

impl ImportMetaResolveDependency {
  pub fn new(
    request: String,
    range: DependencyRange,
    mode: Option<JavascriptParserUrl>,
    optional: bool,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      request,
      range,
      mode,
      optional,
      used_by_exports: None,
    }
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }
}

#[cacheable_dyn]
impl Dependency for ImportMetaResolveDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::BundleUrl
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::ImportMetaResolve
  }

  fn url_mode(&self) -> Option<JavascriptParserUrl> {
    self.mode
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for ImportMetaResolveDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_optional(&self) -> bool {
    self.optional
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    Some(DependencyCondition::new(
      ImportMetaResolveDependencyCondition,
    ))
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ImportMetaResolveDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ImportMetaResolveDependencyTemplate::template_type())
  }
}

impl AsContextDependency for ImportMetaResolveDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ImportMetaResolveDependencyTemplate;

impl ImportMetaResolveDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::ImportMetaResolve)
  }
}

impl DependencyTemplate for ImportMetaResolveDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportMetaResolveDependency>()
      .expect(
        "ImportMetaResolveDependencyTemplate should only be used for ImportMetaResolveDependency",
      );

    render_url_string_dependency(
      &dep.id,
      &dep.request,
      dep.range,
      dep.mode,
      source,
      code_generatable_context,
    );
  }
}

struct ImportMetaResolveDependencyCondition;

impl DependencyConditionFn for ImportMetaResolveDependencyCondition {
  fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let dependency = module_graph
      .dependency_by_id(&connection.dependency_id)
      .downcast_ref::<ImportMetaResolveDependency>()
      .expect("should be ImportMetaResolveDependency");
    url_entry_connection_state(
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      dependency.used_by_exports.as_deref(),
    )
  }
}
