use std::{borrow::Cow, sync::Arc};

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsInner, AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsContextDependency, ConnectionState, Dependency, DependencyCategory, DependencyCodeGeneration,
  DependencyCondition, DependencyConditionFn, DependencyDiagnosticsContext, DependencyId,
  DependencyLocation, DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType,
  ExportPresenceMode, ExportProvided, ExportsInfoArtifact, ExportsType, ForwardId,
  ImportAttributes, ImportPhase, JavascriptParserOptions, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleReferenceOptions, ReferencedExport,
  ReferencedExportPath, ReferencedSpecifier, ResourceIdentifier, RuntimeSpec,
  SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, TerminalBinding, UsedByExports,
  UsedName, create_exports_object_referenced, get_terminal_binding, is_this_free_export,
  property_access, should_reference_call_receiver, to_normal_comment,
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

/// Only the static prefix is emitted by the dependency template. The source
/// following that prefix can reference more properties in one of two ways.
#[cacheable]
#[derive(Debug)]
enum ImportProperties {
  Destructuring(DestructuringAssignmentProperties),
  Computed(ReferencedSpecifier),
}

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
  #[cacheable(with=AsOption<AsInner>)]
  properties: Option<Box<ImportProperties>>,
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
      properties: referenced_properties_in_destructuring
        .map(|props| Box::new(ImportProperties::Destructuring(props))),
      phase,
      attributes,
      resource_identifier,
      loc,
    }
  }

  pub(crate) fn set_computed_properties(&mut self, properties: ReferencedSpecifier) {
    debug_assert!(self.properties.is_none());
    self.properties = Some(Box::new(ImportProperties::Computed(properties)));
  }

  pub(crate) fn has_computed_properties(&self) -> bool {
    matches!(
      self.properties.as_deref(),
      Some(ImportProperties::Computed(_))
    )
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

  /// Usage analysis and branch guards see the complete path. Codegen only replaces
  /// the static prefix returned by `get_ids`.
  pub(crate) fn referenced_ids<'a>(&'a self, mg: &'a ModuleGraph) -> Cow<'a, [Atom]> {
    let ids = self.get_ids(mg);
    match self.properties.as_deref() {
      Some(ImportProperties::Computed(suffix)) if ids.is_empty() => Cow::Borrowed(&suffix.names),
      Some(ImportProperties::Computed(suffix)) => Cow::Owned([ids, &suffix.names].concat()),
      _ => Cow::Borrowed(ids),
    }
  }

  pub fn imported_name(&self) -> &Atom {
    self.ids.first().unwrap_or(&self.name)
  }

  pub fn get_referenced_exports_in_destructuring(
    &self,
    ids: Option<&[Atom]>,
  ) -> Vec<ReferencedExport> {
    if let Some(ImportProperties::Destructuring(referenced_properties)) = self.properties.as_deref()
    {
      let mut refs = Vec::new();
      referenced_properties.traverse_on_leaf(&mut |stack| {
        let mut name = ReferencedExportPath::from(ids.unwrap_or_default());
        name.extend(stack.iter().map(|p| p.id.clone()));
        refs.push(
          ReferencedExport::from(name)
            .with_can_mangle(stack.iter().all(|p| p.can_mangle))
            .with_can_inline(false)
            .with_ns_access(self.ns_access),
        );
      });
      refs
    } else if let Some(ids) = ids {
      let can_rewrite = self.properties.is_none();
      vec![
        ReferencedExport::from(ids)
          .with_can_mangle(can_rewrite)
          // Need access the export value to trigger side effects for deferred module
          .with_can_inline(can_rewrite && !self.phase.is_defer())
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
    let path = self.referenced_ids(module_graph);
    let mut ids = path.as_ref();
    if ids.is_empty() && self.properties.is_none() {
      return create_exports_object_referenced();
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
          ids = &ids[1..];
        }
        ExportsType::Dynamic => {
          return create_exports_object_referenced();
        }
        _ => {}
      }
    }

    let exports_info = || exports_info_artifact.get_exports_info_data(&module.identifier());
    let needs_receiver = match self.properties.as_deref() {
      Some(ImportProperties::Computed(suffix)) => {
        // The emitted call still passes the namespace as `this`.
        suffix.is_call
          && (suffix.namespace_object_as_context
            || !is_this_free_export(exports_info(), ids, module_graph, exports_info_artifact))
      }
      _ => {
        self.call
          && !self.direct_import
          && (self.namespace_object_as_context
            || should_reference_call_receiver(
              ids,
              exports_type,
              exports_info_artifact,
              exports_info(),
            ))
      }
    };
    if needs_receiver {
      ids = &ids[..ids.len().saturating_sub(1)];
    }
    let mut refs = self.get_referenced_exports_in_destructuring((!ids.is_empty()).then_some(ids));
    if self.properties.is_some() {
      // A provided CommonJS export can still be a getter that observes its
      // receiver. Narrow only to ESM bindings and namespace re-exports.
      let is_binding = |path: &[Atom]| {
        let Some(info) =
          exports_info().get_read_only_export_info_recursive(exports_info_artifact, path)
        else {
          return false;
        };
        matches!(info.provided(), Some(ExportProvided::Provided))
          && match get_terminal_binding(info, module_graph, exports_info_artifact) {
            Some(TerminalBinding::ExportsInfo(_)) => true,
            Some(TerminalBinding::ExportInfo(id)) => {
              id.as_data(exports_info_artifact).terminal_binding()
            }
            None => false,
          }
      };
      for r in &mut refs {
        // The final key of an `in` test is never read.
        let len = r
          .name
          .len()
          .saturating_sub(usize::from(self.evaluated_in_operator));
        if !r.can_mangle() && len > 0 && !is_binding(&r.name[..len]) {
          let Some(prefix) = (1..len).rev().find(|&end| is_binding(&r.name[..end])) else {
            return create_exports_object_referenced();
          };
          r.name.truncate(prefix);
        }
      }
    }
    refs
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
    target_active: bool,
    code_generatable_context: &mut TemplateContext,
  ) -> String {
    let TemplateContext {
      compilation,
      concatenation_scope,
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
      } else if dep.namespace_object_as_context
        // Inactive connections only reach here for inlined exports
        && target_active
        && let Some((last, receiver_ids)) = ids.split_last()
      {
        scope.create_module_reference(
          con.module_identifier(),
          ModuleReferenceOptions {
            ids: receiver_ids.to_vec(),
            asi_safe: Some(asi_safe),
            deferred_import: dep.phase.is_defer(),
            ..Default::default()
          },
        ) + property_access(std::slice::from_ref(last), 0).as_str()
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
      esm_import_dependency_apply(dep, dep.source_order, dep.phase, code_generatable_context);
      let TemplateContext {
        compilation,
        module,
        runtime,
        init_fragments,
        runtime_template,
        ..
      } = code_generatable_context;
      runtime_template.export_from_import(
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
      )
    }
  }

  fn render_evaluated_in_operator(
    &self,
    ids: &[Atom],
    dep: &ESMImportSpecifierDependency,
    connection: Option<&ModuleGraphConnection>,
    target_active: bool,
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
          target_active,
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
    let target_active = connection.is_none_or(|con| {
      con.is_target_active(
        module_graph,
        runtime,
        &compilation.module_graph_cache_artifact,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &compilation.exports_info_artifact,
      )
    });
    // Early return if target is not active and export is not inlined
    if let Some(con) = connection
      && !target_active
      && !is_export_inlined(
        &compilation.exports_info_artifact,
        con.module_identifier(),
        ids,
        runtime,
      )
    {
      return;
    }

    if dep.evaluated_in_operator && !dep.has_computed_properties() {
      return self.render_evaluated_in_operator(
        ids,
        dep,
        connection,
        target_active,
        source,
        code_generatable_context,
      );
    }

    let export_expr = self.get_code_for_ids(
      ids,
      dep,
      connection,
      dep.asi_safe,
      target_active,
      code_generatable_context,
    );

    if dep.shorthand {
      source.insert(dep.range.end, format!(": {export_expr}"), None);
    } else {
      source.replace(dep.range.start, dep.range.end, export_expr, None);
    }

    if let Some(ImportProperties::Destructuring(referenced_properties)) = dep.properties.as_deref()
    {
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
        if !prop.can_mangle {
          return;
        }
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
