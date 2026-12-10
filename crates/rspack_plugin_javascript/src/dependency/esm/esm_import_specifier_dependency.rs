use std::sync::Arc;

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsContextDependency, Compilation, ConnectionState, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyCondition, DependencyConditionFn,
  DependencyDiagnosticsContext, DependencyId, DependencyLocation, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, ExportPresenceMode, ExportProvided,
  ExportsInfoArtifact, ExportsType, ForwardId, ImportAttributes, ImportPhase,
  JavascriptParserOptions, Module, ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleGraphConnection, ModuleReferenceOptions, ReferencedExport, ResourceIdentifier, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsageState, UsedByExports,
  UsedName, create_exports_object_referenced, is_this_free_export, property_access,
  should_reference_call_receiver, to_normal_comment,
};
use rspack_error::Diagnostic;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::json_stringify_str;

use super::{
  esm_import_dependency::esm_import_dependency_get_linking_error, esm_import_dependency_apply,
};
use crate::{
  Atom, connection_active_inline_value_for_esm_import_specifier, connection_active_used_by_exports,
  dependency::{
    DependencyBranchGuard, compose_dependency_condition, is_dependency_export_presence_guarded,
  },
  has_impure_deferred_pure_checks, is_export_inlined,
  visitors::DestructuringAssignmentProperties,
};

#[cacheable]
#[derive(Debug)]
pub struct ESMImportSpecifierDependency {
  id: DependencyId,
  #[cacheable(with=AsPreset)]
  request: Atom,
  #[cacheable(with=AsPreset)]
  name: Atom,
  source_order: i32,
  shorthand: bool,
  asi_safe: bool,
  range: DependencyRange,
  #[cacheable(with=AsVec<AsPreset>)]
  ids: Vec<Atom>,
  call: bool,
  direct_import: bool,
  used_by_exports: Option<Arc<UsedByExports>>,
  #[cacheable(with=AsOption<AsCacheable>)]
  branch_guard: Option<DependencyBranchGuard>,
  #[cacheable(with=AsOption<AsCacheable>)]
  referenced_properties_in_destructuring: Option<DestructuringAssignmentProperties>,
  resource_identifier: ResourceIdentifier,
  export_presence_mode: ExportPresenceMode,
  phase: ImportPhase,
  attributes: Option<ImportAttributes>,
  pub evaluated_in_operator: bool,
  loc: Option<DependencyLocation>,
  pub namespace_object_as_context: bool,
  ns_access: bool,
}

impl ESMImportSpecifierDependency {
  #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
  pub fn new(
    request: Atom,
    name: Atom,
    source_order: i32,
    shorthand: bool,
    asi_safe: bool,
    range: DependencyRange,
    ids: Vec<Atom>,
    call: bool,
    direct_import: bool,
    ns_access: bool,
    export_presence_mode: ExportPresenceMode,
    referenced_properties_in_destructuring: Option<DestructuringAssignmentProperties>,
    phase: ImportPhase,
    attributes: Option<ImportAttributes>,
    resource_identifier: ResourceIdentifier,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      request,
      name,
      source_order,
      shorthand,
      asi_safe,
      range,
      ids,
      call,
      direct_import,
      export_presence_mode,
      used_by_exports: None,
      branch_guard: None,
      evaluated_in_operator: false,
      namespace_object_as_context: false,
      ns_access,
      referenced_properties_in_destructuring,
      phase,
      attributes,
      resource_identifier,
      loc,
    }
  }

  fn is_this_free_call(&self, ids: &[Atom], compilation: &rspack_core::Compilation) -> bool {
    if compilation.hot || !self.call || !self.direct_import {
      return false;
    }
    let module_graph = compilation.get_module_graph();
    module_graph
      .module_identifier_by_dependency_id(&self.id)
      .is_some_and(|module| {
        is_this_free_export(
          compilation
            .exports_info_artifact
            .get_exports_info_data(module),
          ids,
          module_graph,
          &compilation.exports_info_artifact,
        )
      })
  }

  pub fn get_ids<'a>(&'a self, mg: &'a ModuleGraph) -> &'a [Atom] {
    mg.get_dep_meta_if_existing(&self.id)
      .map_or(self.ids.as_slice(), |meta| meta.ids.as_slice())
  }

  pub fn imported_name(&self) -> &Atom {
    self.ids.first().unwrap_or(&self.name)
  }

  pub fn get_referenced_exports_in_destructuring(
    &self,
    ids: Option<&[Atom]>,
  ) -> Vec<ReferencedExport> {
    if let Some(referenced_properties) = &self.referenced_properties_in_destructuring {
      let mut refs = Vec::new();
      referenced_properties.traverse_on_leaf(&mut |stack| {
        let ids_in_destructuring = stack.iter().map(|p| p.id.clone());
        if let Some(ids) = ids {
          let mut ids = ids.to_vec();
          ids.extend(ids_in_destructuring);
          refs.push(ids);
        } else {
          refs.push(ids_in_destructuring.collect::<Vec<_>>());
        }
      });
      refs
        .into_iter()
        // Do not inline if there are any places where used as destructuring
        .map(|name| {
          ReferencedExport::from(name)
            .with_can_inline(false)
            .with_ns_access(self.ns_access)
        })
        .collect::<Vec<_>>()
    } else if let Some(v) = ids {
      vec![
        ReferencedExport::from(v)
          // Need access the export value to trigger side effects for deferred module
          .with_can_inline(!self.phase.is_defer())
          .with_ns_access(self.ns_access),
      ]
    } else {
      create_exports_object_referenced()
    }
  }

  pub fn create_export_presence_mode(options: &JavascriptParserOptions) -> ExportPresenceMode {
    options
      .import_exports_presence
      .or(options.exports_presence)
      .unwrap_or(ExportPresenceMode::Error)
  }

  pub fn set_used_by_exports(&mut self, used_by_exports: Option<Arc<UsedByExports>>) {
    self.used_by_exports = used_by_exports;
  }

  pub fn used_by_exports(&self) -> Option<&UsedByExports> {
    self.used_by_exports.as_deref()
  }

  pub fn set_branch_guard(&mut self, guard: DependencyBranchGuard) {
    self.branch_guard = Some(match self.branch_guard.take() {
      Some(old_guard) => old_guard.and(guard),
      None => guard,
    });
  }
}

#[cacheable_dyn]
impl Dependency for ESMImportSpecifierDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn loc(&self) -> Option<DependencyLocation> {
    self.loc.clone()
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn source_order(&self) -> Option<i32> {
    Some(self.source_order)
  }

  fn get_phase(&self) -> ImportPhase {
    self.phase
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    self.attributes.as_ref()
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::EsmImportSpecifier
  }

  fn get_module_evaluation_side_effects_state(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    _module_chain: &mut IdentifierSet,
    _connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    ConnectionState::Active(false)
  }

  fn resource_identifier(&self) -> Option<&str> {
    Some(&self.resource_identifier)
  }

  // #[tracing::instrument(skip_all)]
  fn get_diagnostics(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    diagnostics_context: &DependencyDiagnosticsContext,
  ) -> Option<Vec<Diagnostic>> {
    let module = module_graph.get_parent_module(&self.id)?;
    let module = module_graph.module_by_identifier(module)?;
    let should_error = self
      .export_presence_mode
      .get_effective_export_presence(module.as_ref())?;

    if let Some(branch_guard) = &self.branch_guard
      && is_dependency_export_presence_guarded(branch_guard, self, module_graph)
    {
      return None;
    }

    if let Some(diagnostic) = esm_import_dependency_get_linking_error(
      self,
      self.get_ids(module_graph),
      module_graph,
      module_graph_cache,
      exports_info_artifact,
      &self.name,
      false,
      should_error,
      diagnostics_context,
    ) {
      return Some(vec![diagnostic]);
    }
    None
  }

  fn get_referenced_exports(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<&RuntimeSpec>,
  ) -> Vec<ReferencedExport> {
    let mut ids = self.get_ids(module_graph);
    // namespace import
    if ids.is_empty() {
      return self.get_referenced_exports_in_destructuring(None);
    }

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

    if let Some(id) = ids.first()
      && id == "default"
    {
      match exports_type {
        ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
          if ids.len() == 1 {
            return self.get_referenced_exports_in_destructuring(None);
          }
          ids = &ids[1..];
        }
        ExportsType::Dynamic => {
          return create_exports_object_referenced();
        }
        _ => {}
      }
    }

    if self.call
      && !self.direct_import
      && (self.namespace_object_as_context
        || should_reference_call_receiver(
          ids,
          exports_type,
          exports_info_artifact,
          exports_info_artifact.get_exports_info_data(&module.identifier()),
        ))
    {
      // remove last one
      ids = &ids[..ids.len().saturating_sub(1)];
      if ids.is_empty() {
        return create_exports_object_referenced();
      }
    }
    self.get_referenced_exports_in_destructuring(Some(ids))
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }

  fn forward_id(&self) -> ForwardId {
    if let Some(id) = self.ids.first() {
      ForwardId::Id(id.clone())
    } else {
      ForwardId::All
    }
  }
}

#[cacheable_dyn]
impl ModuleDependency for ESMImportSpecifierDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    compose_dependency_condition(
      Some(DependencyCondition::new(
        ESMImportSpecifierDependencyCondition,
      )),
      self.branch_guard.as_ref(),
    )
  }
}

impl AsContextDependency for ESMImportSpecifierDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMImportSpecifierDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &rspack_core::Compilation,
    runtime: Option<&RuntimeSpec>,
  ) {
    // Case: `import { value } from "./file.js"` where `value` is an inlinable
    // const export. Once the import is inlined, the connection can become
    // inactive, so get_module_graph_hash may not include the target module's
    // exports_info. Code generation still reads the inlined value from
    // get_used_name(...), so hash it here to avoid reusing stale generated code
    // when the target const value changes.
    let module_graph = compilation.get_module_graph();
    let ids = self.get_ids(module_graph);
    let Some(module) = module_graph.get_module_by_dependency_id(&self.id) else {
      return;
    };
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(&module.identifier());
    if self.is_this_free_call(ids, compilation) {
      self.range.hash(hasher);
      ids.hash(hasher);
      true.hash(hasher);
    }
    if let Some(UsedName::Inlined(inlined)) =
      exports_info.get_used_name(&compilation.exports_info_artifact, runtime, ids)
    {
      ids.hash(hasher);
      inlined.hash(hasher);
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMImportSpecifierDependencyTemplate::template_type())
  }
}

#[cacheable]
#[derive(Debug, Clone, Default)]
pub struct ESMImportSpecifierDependencyTemplate;

impl ESMImportSpecifierDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::EsmImportSpecifier)
  }

  fn get_code_for_ids(
    &self,
    ids: &[Atom],
    dep: &ESMImportSpecifierDependency,
    connection: Option<&ModuleGraphConnection>,
    asi_safe: bool,
    code_generatable_context: &mut TemplateContext,
  ) -> String {
    let TemplateContext {
      compilation,
      concatenation_scope,
      runtime,
      ..
    } = code_generatable_context;
    if let Some(scope) = concatenation_scope
      && let Some(con) = connection
      && scope.is_module_in_scope(con.module_identifier())
    {
      if ids.is_empty() {
        scope.create_module_reference(
          con.module_identifier(),
          ModuleReferenceOptions {
            asi_safe: Some(asi_safe),
            deferred_import: dep.phase.is_defer(),
            ..Default::default()
          },
        )
      } else if dep.namespace_object_as_context {
        match compilation
          .exports_info_artifact
          .get_exports_info_data(con.module_identifier())
          .get_used_name(&compilation.exports_info_artifact, *runtime, ids)
        {
          Some(UsedName::Normal(used_name)) => {
            scope.create_module_reference(
              con.module_identifier(),
              ModuleReferenceOptions {
                asi_safe: Some(asi_safe),
                deferred_import: dep.phase.is_defer(),
                ..Default::default()
              },
            ) + property_access(used_name, 0).as_str()
          }
          Some(UsedName::Inlined(inlined)) => inlined.render(&to_normal_comment(&format!(
            "inlined export {}",
            property_access(ids, 0)
          ))),
          None => {
            let mut result =
              to_normal_comment(&format!("unused export {}", property_access(ids, 0)));
            result.push_str(" undefined");
            result
          }
        }
      } else {
        scope.create_module_reference(
          con.module_identifier(),
          ModuleReferenceOptions {
            asi_safe: Some(asi_safe),
            ids: ids.to_vec(),
            call: dep.call,
            direct_import: dep.direct_import,
            this_free: dep.is_this_free_call(ids, compilation),
            deferred_import: dep.phase.is_defer(),
            ..Default::default()
          },
        )
      }
    } else {
      let mg = code_generatable_context.compilation.get_module_graph();
      let target_module = mg.get_module_by_dependency_id(&dep.id);
      let import_var = code_generatable_context.compilation.get_import_var(
        code_generatable_context.module.identifier(),
        target_module,
        dep.user_request(),
        dep.phase,
        code_generatable_context.runtime,
      );
      let this_free = dep.is_this_free_call(ids, code_generatable_context.compilation);
      esm_import_dependency_apply(
        dep,
        dep.source_order,
        dep.phase,
        code_generatable_context,
        (dep.ns_access || dep.ids.is_empty()).then_some(&dep.name),
      );
      let TemplateContext {
        compilation,
        module,
        runtime,
        concatenation_scope,
        init_fragments,
        runtime_template,
        data,
      } = code_generatable_context;
      let export_expr = runtime_template.export_from_import(
        compilation,
        init_fragments,
        *module,
        *runtime,
        true,
        &dep.request,
        &import_var,
        ids,
        &dep.id,
        dep.call,
        !dep.direct_import || this_free,
        Some(dep.shorthand || asi_safe),
        dep.phase,
      );
      if compilation.dependency_import_binding_scopes
        && concatenation_scope.is_none()
        && dep.phase == ImportPhase::Evaluation
        && let Some(target_module) = target_module
        && !dep.ns_access
        && !dep.evaluated_in_operator
        // For a named import, the first authored ID is the imported export.
        // Strip the member path only if redirection preserved that suffix.
        && let Some(members) = dep.ids.get(1..)
        && let Some(binding_ids) = ids.strip_suffix(members)
        && !binding_ids.is_empty()
        && import_preserves_json_shape(compilation, target_module.as_ref(), binding_ids, *runtime)
      {
        let expression = if members.is_empty() {
          let value = export_expr.strip_prefix(';').unwrap_or(&export_expr);
          if dep.call {
            value
              .strip_prefix("(0,")
              .and_then(|access| access.strip_suffix(')'))
              .unwrap_or(value)
              .to_owned()
          } else {
            value.to_owned()
          }
        } else {
          runtime_template.export_from_import(
            compilation,
            &mut Vec::new(),
            *module,
            *runtime,
            true,
            &dep.request,
            &import_var,
            binding_ids,
            &dep.id,
            false,
            false,
            Some(true),
            dep.phase,
          )
        };
        data.record_import_binding(dep.name.clone(), expression);
      }
      export_expr
    }
  }

  fn render_evaluated_in_operator(
    &self,
    ids: &[Atom],
    dep: &ESMImportSpecifierDependency,
    connection: Option<&ModuleGraphConnection>,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let Some(con) = connection else {
      return;
    };
    if ids.is_empty() {
      source.replace_static(dep.range.start, dep.range.end, " true", None);
      return;
    }
    let TemplateContext {
      runtime,
      module: self_module,
      ..
    } = code_generatable_context;
    let compilation = code_generatable_context.compilation;
    let mg = compilation.get_module_graph();
    let Some(module) = mg.get_module_by_dependency_id(&dep.id) else {
      return;
    };
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(con.module_identifier());
    let exports_type = module.get_exports_type(
      mg,
      &compilation.module_graph_cache_artifact,
      &compilation.exports_info_artifact,
      self_module.build_meta().strict_esm_module(),
    );
    let first = ids
      .first()
      .expect("Empty ids is not possible for evaluated in operator esm import specifier");
    let value = match exports_type {
      ExportsType::DefaultWithNamed => {
        if first == "default" {
          if ids.len() == 1 {
            Some(ExportProvided::Provided)
          } else {
            exports_info.is_export_provided(&compilation.exports_info_artifact, &ids[1..])
          }
        } else {
          exports_info.is_export_provided(&compilation.exports_info_artifact, ids)
        }
      }
      ExportsType::Namespace => {
        if first == "__esModule" {
          if ids.len() == 1 {
            Some(ExportProvided::Provided)
          } else {
            None
          }
        } else {
          exports_info.is_export_provided(&compilation.exports_info_artifact, ids)
        }
      }
      ExportsType::Dynamic => {
        if first != "default" {
          exports_info.is_export_provided(&compilation.exports_info_artifact, ids)
        } else {
          None
        }
      }
      ExportsType::DefaultOnly => None,
    };
    match value {
      Some(ExportProvided::Provided) => {
        source.replace_static(dep.range.start, dep.range.end, " true", None);
      }
      Some(ExportProvided::NotProvided) => {
        source.replace_static(dep.range.start, dep.range.end, " false", None)
      }
      _ => {
        let used_name_ids = if matches!(exports_type, ExportsType::DefaultWithNamed)
          && first == "default"
          && ids.len() > 1
        {
          &ids[1..]
        } else {
          ids
        };
        let Some(used_name) = exports_info
          .get_used_name(&compilation.exports_info_artifact, *runtime, used_name_ids)
          .and_then(|used_name| match used_name {
            UsedName::Normal(names) => names.last().cloned(),
            UsedName::Inlined(inlined) => inlined.suffix_ids().last().cloned(),
          })
        else {
          return;
        };
        let code = self.get_code_for_ids(
          &ids[..(ids.len() - 1)],
          dep,
          connection,
          true,
          code_generatable_context,
        );
        source.replace(
          dep.range.start,
          dep.range.end,
          format!("{} in {code}", json_stringify_str(used_name.as_str())),
          None,
        )
      }
    }
  }
}

fn import_preserves_json_shape(
  compilation: &Compilation,
  module: &dyn Module,
  ids: &[Atom],
  runtime: Option<&RuntimeSpec>,
) -> bool {
  if !module
    .build_info()
    .json_data
    .as_ref()
    .is_some_and(|data| data.is_object() || data.is_array())
  {
    return true;
  }
  let artifact = &compilation.exports_info_artifact;
  let exports = artifact.get_exports_info_data(&module.identifier());
  // JSON generation may prune and rename keys when only individual
  // properties are used. A debugger binding represents the entire value.
  if exports.other_exports_info().get_used(runtime) != UsageState::Unused {
    return true;
  }
  // A JSON default import reads the root object itself.
  let ids = ids.strip_prefix(&[Atom::from("default")]).unwrap_or(ids);
  !ids.is_empty()
    && exports
      .get_read_only_export_info_recursive(artifact, ids)
      .is_some_and(|info| {
        info.get_used(runtime) != UsageState::OnlyPropertiesUsed
          || info.exports_info().is_none_or(|nested| {
            nested
              .as_data(artifact)
              .other_exports_info()
              .get_used(runtime)
              != UsageState::Unused
          })
      })
}

impl DependencyTemplate for ESMImportSpecifierDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMImportSpecifierDependency>()
      .expect(
        "ESMImportSpecifierDependencyTemplate should only be used for ESMImportSpecifierDependency",
      );
    let compilation = code_generatable_context.compilation;
    let runtime = code_generatable_context.runtime;
    let module_graph = compilation.get_module_graph();
    let ids = dep.get_ids(module_graph);
    let connection = module_graph.connection_by_dependency_id(&dep.id);
    // Early return if target is not active and export is not inlined
    if let Some(con) = connection
      && !con.is_target_active(
        module_graph,
        runtime,
        &compilation.module_graph_cache_artifact,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &compilation.exports_info_artifact,
      )
      && !is_export_inlined(
        &compilation.exports_info_artifact,
        con.module_identifier(),
        ids,
        runtime,
      )
    {
      return;
    }

    if dep.evaluated_in_operator {
      return self.render_evaluated_in_operator(
        ids,
        dep,
        connection,
        source,
        code_generatable_context,
      );
    }

    let export_expr =
      self.get_code_for_ids(ids, dep, connection, dep.asi_safe, code_generatable_context);

    if dep.shorthand {
      source.insert(dep.range.end, format!(": {export_expr}"), None);
    } else {
      source.replace(dep.range.start, dep.range.end, export_expr, None);
    }

    if let Some(referenced_properties) = &dep.referenced_properties_in_destructuring {
      let mut prefixed_ids = ids.to_vec();

      let Some(module) = module_graph.get_module_by_dependency_id(&dep.id) else {
        return;
      };

      if ids.first().is_some_and(|id| id == "default") {
        let exports_type = module.get_exports_type(
          module_graph,
          &compilation.module_graph_cache_artifact,
          &compilation.exports_info_artifact,
          code_generatable_context
            .module
            .build_meta()
            .strict_esm_module(),
        );
        if matches!(
          exports_type,
          ExportsType::DefaultOnly | ExportsType::DefaultWithNamed
        ) && !ids.is_empty()
        {
          prefixed_ids = ids[1..].to_vec();
        }
      }

      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data(&module.identifier());
      referenced_properties.traverse_on_enter(&mut |stack| {
        let prop = stack.last().expect("should have last");
        let mut concated_ids = prefixed_ids.clone();
        concated_ids.extend(stack.iter().map(|p| p.id.clone()));
        let Some(new_name) = exports_info
          .get_used_name(&compilation.exports_info_artifact, runtime, &concated_ids)
          .and_then(|used| match used {
            UsedName::Normal(names) => names.last().cloned(),
            UsedName::Inlined(inlined) => {
              unreachable!("should not inline for destructuring {:#?}", inlined)
            }
          })
        else {
          return;
        };

        if new_name == prop.id {
          return;
        }

        let comment = to_normal_comment(prop.id.as_str());
        let key = format!("{comment}{}", json_stringify_str(new_name.as_str()));
        let content = if prop.shorthand {
          format!("{key}: {}", prop.id)
        } else {
          key
        };
        source.replace(prop.range.start, prop.range.end, content, None);
      });
    }
  }
}

struct ESMImportSpecifierDependencyCondition;

fn connection_active_for_esm_import_specifier(
  dependency: &ESMImportSpecifierDependency,
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  if !connection_active_inline_value_for_esm_import_specifier(
    dependency,
    connection,
    runtime,
    module_graph,
    exports_info_artifact,
  ) {
    return false;
  }

  if let Some(used_by_exports) = dependency.used_by_exports.as_deref() {
    if has_impure_deferred_pure_checks(module_graph, exports_info_artifact, used_by_exports) {
      return true;
    }

    if used_by_exports.is_false_without_deferred_pure_checks() {
      return false;
    }
  }

  match dependency.used_by_exports.as_deref() {
    Some(_) => connection_active_used_by_exports(
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      dependency.used_by_exports.as_deref(),
    ),
    None => true,
  }
}

impl DependencyConditionFn for ESMImportSpecifierDependencyCondition {
  fn is_connection_active(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    let dependency = module_graph.dependency_by_id(&connection.dependency_id);
    let dependency = dependency
      .downcast_ref::<ESMImportSpecifierDependency>()
      .expect("should be ESMImportSpecifierDependency");
    connection_active_for_esm_import_specifier(
      dependency,
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
    )
  }

  fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    ConnectionState::Active(self.is_connection_active(
      connection,
      runtime,
      module_graph,
      _module_graph_cache,
      _side_effects_state_artifact,
      exports_info_artifact,
    ))
  }
}
