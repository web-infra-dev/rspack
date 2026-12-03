use std::sync::{Arc, LazyLock};

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsOption, AsPreset, AsVec},
};
use rspack_core::{
  AsContextDependency, Compilation, ConnectionState, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyCondition, DependencyConditionFn, DependencyId,
  DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType, ExportsInfoArtifact,
  ExportsType, ImportAttributes, ImportPhase, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleGraphConnection, ReferencedSpecifier, ResourceIdentifier,
  RuntimeSpec, SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsedByExports,
  UsedByExportsCondition, create_dynamic_import_referenced_exports,
  create_exports_object_referenced, dynamic_import_may_have_then_export,
};
use rspack_hash::{RspackHash, RspackHasher};

use super::{ImportEagerDependency, create_resource_identifier_for_esm_dependency};
use crate::{
  Atom, connection_active_used_by_exports,
  dependency::{DependencyBranchGuard, compose_dependency_condition},
};

#[cacheable]
#[derive(Debug)]
pub struct ImportDependency {
  pub id: DependencyId,
  #[cacheable(with=AsPreset)]
  request: Atom,
  pub range: DependencyRange,
  #[cacheable(with=AsOption<AsVec<AsCacheable>>)]
  referenced_specifiers: Option<Vec<ReferencedSpecifier>>,
  can_mangle_specifiers: bool,
  preserve_then_export: bool,
  attributes: Option<ImportAttributes>,
  phase: ImportPhase,
  pub comments: Vec<(bool, String)>,
  resource_identifier: ResourceIdentifier,
  optional: bool,
  used_by_exports: Option<Arc<UsedByExports>>,
  #[cacheable(with=AsOption<AsCacheable>)]
  branch_guard: Option<DependencyBranchGuard>,
}

impl ImportDependency {
  pub fn new(
    request: Atom,
    range: DependencyRange,
    attributes: Option<ImportAttributes>,
    phase: ImportPhase,
    optional: bool,
    comments: Vec<(bool, String)>,
  ) -> Self {
    let resource_identifier =
      create_resource_identifier_for_esm_dependency(request.as_str(), phase, attributes.as_ref());
    Self {
      request,
      range,
      id: DependencyId::new(),
      referenced_specifiers: None,
      can_mangle_specifiers: false,
      preserve_then_export: false,
      attributes,
      phase,
      resource_identifier,
      optional,
      comments,
      used_by_exports: None,
      branch_guard: None,
    }
  }

  pub fn set_referenced_specifiers(&mut self, referenced_specifiers: Vec<ReferencedSpecifier>) {
    self.set_tracked_specifiers(referenced_specifiers, false, false);
  }

  pub(crate) fn set_tracked_specifiers(
    &mut self,
    referenced_specifiers: Vec<ReferencedSpecifier>,
    can_mangle_specifiers: bool,
    preserve_then_export: bool,
  ) {
    self.referenced_specifiers = Some(referenced_specifiers);
    self.can_mangle_specifiers = can_mangle_specifiers;
    self.preserve_then_export = preserve_then_export;
  }

  pub fn set_branch_guard(&mut self, guard: DependencyBranchGuard) {
    self.branch_guard = Some(match self.branch_guard.take() {
      Some(old_guard) => old_guard.and(guard),
      None => guard,
    });
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }

  pub(super) fn used_by_exports(&self) -> Option<&UsedByExports> {
    self.used_by_exports.as_deref()
  }
}

#[cacheable_dyn]
impl Dependency for ImportDependency {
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
    &DependencyType::DynamicImport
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
      let can_mangle = self.can_mangle_specifiers
        && matches!(exports_type, ExportsType::Namespace)
        && module.build_meta().esm()
        && module.as_normal_module().is_some();
      let exports_info = exports_info_artifact.get_exports_info_data(&module.identifier());
      if self.preserve_then_export
        && !can_mangle
        && dynamic_import_may_have_then_export(exports_info)
      {
        return create_exports_object_referenced();
      }
      create_dynamic_import_referenced_exports(
        referenced_specifiers,
        exports_type,
        exports_info_artifact,
        exports_info,
        can_mangle,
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
impl ModuleDependency for ImportDependency {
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
    let inner_graph_condition =
      get_import_dependency_inner_graph_condition(self.used_by_exports.as_deref());
    compose_dependency_condition(inner_graph_condition, self.branch_guard.as_ref())
  }
}

struct ImportDependencyCondition;

static IMPORT_DEPENDENCY_CONDITION: LazyLock<DependencyCondition> =
  LazyLock::new(|| DependencyCondition::new(ImportDependencyCondition));

pub(super) fn get_import_dependency_inner_graph_condition(
  used_by_exports: Option<&UsedByExports>,
) -> Option<DependencyCondition> {
  used_by_exports
    // Bool(true) remains active even when a deferred purity check is impure, so wrapping it in a
    // condition only sends an unconditional connection through runtime condition machinery.
    .filter(|used_by_exports| {
      !matches!(
        used_by_exports.condition(),
        UsedByExportsCondition::Bool(true)
      )
    })
    .map(|_| IMPORT_DEPENDENCY_CONDITION.clone())
}

impl DependencyConditionFn for ImportDependencyCondition {
  fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let dependency = module_graph.dependency_by_id(&connection.dependency_id);
    let used_by_exports = if let Some(dependency) = dependency.downcast_ref::<ImportDependency>() {
      dependency.used_by_exports()
    } else {
      dependency
        .downcast_ref::<ImportEagerDependency>()
        .expect("should be ImportDependency or ImportEagerDependency")
        .used_by_exports()
    };
    ConnectionState::Active(connection_active_used_by_exports(
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      used_by_exports,
    ))
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ImportDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    if let Some(namespace_names) = &compilation
      .build_chunk_graph_artifact
      .dynamic_import_namespace_names
    {
      let namespace_name = compilation
        .get_module_graph()
        .module_identifier_by_dependency_id(&self.id)
        .and_then(|target| namespace_names.get(target));
      namespace_name.as_slice().hash(hasher);
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ImportDependencyTemplate::template_type())
  }
}

impl AsContextDependency for ImportDependency {}

#[cacheable]
#[derive(Debug, Default)]
pub struct ImportDependencyTemplate;

impl ImportDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::DynamicImport)
  }
}

impl DependencyTemplate for ImportDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ImportDependency>()
      .expect("ImportDependencyTemplate can only be applied to ImportDependency");
    let range = dep.range().expect("ImportDependency should have range");
    let module_graph = code_generatable_context.compilation.get_module_graph();
    let block = module_graph.get_parent_block(dep.id());
    let mut content = code_generatable_context
      .runtime_template
      .module_namespace_promise(
        code_generatable_context.compilation,
        code_generatable_context.module.identifier(),
        dep.id(),
        block,
        dep.request(),
        dep.dependency_type().as_str(),
        false,
        dep.get_phase(),
      );
    if dep.get_phase().is_source() {
      content = format!(
        "{content}.then({})",
        code_generatable_context
          .runtime_template
          .returning_function("m[\"default\"]", "m")
      );
    }
    source.replace(range.start, range.end, content, None);
  }
}
