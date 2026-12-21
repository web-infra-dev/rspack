use std::sync::Arc;

use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, ConnectionState, Context, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyCondition, DependencyConditionFn, DependencyId,
  DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType, ExportsInfoArtifact,
  JavascriptParserUrl, ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleGraphConnection, ReferencedExport, ResourceIdentifier, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsedByExports,
  create_exports_object_referenced,
};

use super::create_resource_identifier_for_contextual_commonjs_dependency;
use crate::dependency::{render_url_string_dependency, url_entry_connection_state};

#[cacheable]
#[derive(Debug)]
pub struct RequireResolveDependency {
  pub id: DependencyId,
  pub request: String,
  pub weak: bool,
  range: DependencyRange,
  optional: bool,
  context: Option<Context>,
  resource_identifier: ResourceIdentifier,
  url_bundle: bool,
  mode: Option<JavascriptParserUrl>,
  used_by_exports: Option<Arc<UsedByExports>>,
}

impl RequireResolveDependency {
  pub fn new(request: String, range: DependencyRange, weak: bool, optional: bool) -> Self {
    Self {
      range,
      request,
      weak,
      optional,
      id: DependencyId::new(),
      context: None,
      resource_identifier: Default::default(),
      url_bundle: false,
      mode: None,
      used_by_exports: None,
    }
  }

  pub fn new_contextual(
    request: String,
    range: DependencyRange,
    weak: bool,
    optional: bool,
    context: Context,
  ) -> Self {
    let resource_identifier = create_resource_identifier_for_contextual_commonjs_dependency(
      "require.resolve",
      &context,
      &request,
    )
    .into();
    Self {
      context: Some(context),
      resource_identifier,
      ..Self::new(request, range, weak, optional)
    }
  }

  pub fn new_url_bundle(
    request: String,
    range: DependencyRange,
    optional: bool,
    mode: Option<JavascriptParserUrl>,
    context: Option<Context>,
  ) -> Self {
    let dep = if let Some(context) = context {
      Self::new_contextual(request, range, false, optional, context)
    } else {
      Self::new(request, range, false, optional)
    };
    Self {
      url_bundle: true,
      mode,
      ..dep
    }
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }
}

#[cacheable_dyn]
impl Dependency for RequireResolveDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    if self.url_bundle {
      &DependencyCategory::BundleUrl
    } else {
      &DependencyCategory::CommonJS
    }
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::RequireResolve
  }

  fn url_mode(&self) -> Option<JavascriptParserUrl> {
    self.mode
  }

  fn get_context(&self) -> Option<&Context> {
    self.context.as_ref()
  }

  fn resource_identifier(&self) -> Option<&str> {
    self
      .context
      .as_ref()
      .map(|_| self.resource_identifier.as_str())
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn get_referenced_exports(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<&RuntimeSpec>,
  ) -> Vec<ReferencedExport> {
    if self.url_bundle {
      create_exports_object_referenced()
    } else {
      vec![]
    }
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for RequireResolveDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn weak(&self) -> bool {
    self.weak
  }

  fn get_optional(&self) -> bool {
    self.optional
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    self
      .url_bundle
      .then(|| DependencyCondition::new(RequireResolveUrlBundleCondition))
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for RequireResolveDependency {
  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(RequireResolveDependencyTemplate::template_type())
  }
}

impl AsContextDependency for RequireResolveDependency {}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct RequireResolveDependencyTemplate;

impl RequireResolveDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::RequireResolve)
  }
}

impl DependencyTemplate for RequireResolveDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<RequireResolveDependency>()
      .expect("RequireResolveDependencyTemplate should only be used for RequireResolveDependency");

    if dep.url_bundle {
      render_url_string_dependency(
        &dep.id,
        &dep.request,
        dep.range,
        dep.mode,
        source,
        code_generatable_context,
      );
      return;
    }

    source.replace(
      dep.range.start,
      dep.range.end,
      code_generatable_context.runtime_template.module_id(
        code_generatable_context.compilation,
        &dep.id,
        &dep.request,
        dep.weak,
      ),
      None,
    );
  }
}

struct RequireResolveUrlBundleCondition;

impl DependencyConditionFn for RequireResolveUrlBundleCondition {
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
      .downcast_ref::<RequireResolveDependency>()
      .expect("should be RequireResolveDependency");
    url_entry_connection_state(
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      dependency.used_by_exports.as_deref(),
    )
  }
}
