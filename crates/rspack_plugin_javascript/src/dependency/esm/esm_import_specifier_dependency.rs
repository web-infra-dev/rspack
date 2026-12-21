use std::sync::{Arc, LazyLock};

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsInner, AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, BuildMetaExportsType, ConnectionState, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyCondition, DependencyConditionFn,
  DependencyDiagnosticsContext, DependencyId, DependencyLocation, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, ExportPresenceMode, ExportProvided,
  ExportsInfoArtifact, ExportsType, ForwardId, GetTargetResult, ImportAttributes, ImportPhase,
  InitFragmentExt, InitFragmentKey, InitFragmentStage, JavascriptParserOptions, ModuleDependency,
  ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier,
  ModuleReferenceFlags, NormalInitFragment, ReferencedExport, ReferencedExportPath,
  ResourceIdentifier, RuntimeSpec, SideEffectsStateArtifact, TemplateContext,
  TemplateReplaceSource, UsedByExports, UsedName, UsedNameItem, create_exports_object_referenced,
  get_exports_type, get_target, is_this_free_export, property_access,
  should_reference_call_receiver, to_normal_comment,
};
use rspack_error::Diagnostic;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::json_stringify_str;
use rustc_hash::FxHashSet;
use smallvec::smallvec;

use super::{
  esm_import_dependency::esm_import_dependency_get_linking_error, esm_import_dependency_apply,
};
use crate::{
  Atom, connection_active_inline_value_for_esm_import_specifier, connection_active_used_by_exports,
  define_plugin::VALUE_DEP_PREFIX,
  dependency::{
    DependencyBranchGuard, compose_dependency_condition, is_dependency_export_presence_guarded,
  },
  has_impure_deferred_pure_checks, is_export_inlined,
  visitors::DestructuringAssignmentProperties,
};

// Match webpack's explicit setter. A getter alone can lose the write during minification.
const THROW_READ_ONLY: &str = r#"throw new TypeError("Assignment to constant variable.");"#;

#[cacheable]
#[derive(Debug)]
pub(crate) enum LogicalAssignment {
  And,
  Or,
  Nullish,
}

#[cacheable]
#[derive(Debug)]
pub(crate) struct ComputedWrite {
  #[cacheable(with=AsPreset)]
  pub helper: Atom,
  pub member: DependencyRange,
  pub key: DependencyRange,
  #[cacheable(with=AsOption<AsPreset>)]
  pub name: Option<Atom>,
}

impl ComputedWrite {
  fn needs_setter(
    &self,
    target: &ModuleGraphConnection,
    exports_type: ExportsType,
    context: &TemplateContext,
  ) -> bool {
    match exports_type {
      ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => true,
      ExportsType::Dynamic => false,
      ExportsType::Namespace => {
        // Loose interop returns the mutable CommonJS object for __esModule.
        let compilation = context.compilation;
        let id = target.module_identifier();
        let Some(module) = compilation.get_module_graph().module_by_identifier(id) else {
          return false;
        };
        if module.build_meta().exports_type() != BuildMetaExportsType::Namespace {
          return false;
        }
        // A known ESM getter already rejects writes. Keep the original [key].
        let info = compilation.exports_info_artifact.get_exports_info_data(id);
        !context.module.build_info().strict
          || !self.name.as_ref().is_some_and(|name| {
            matches!(
              info.get_read_only_export_info(name).provided(),
              Some(ExportProvided::Provided)
            )
          })
      }
    }
  }
}

#[cacheable]
#[derive(Debug)]
pub(crate) enum ImportAccess {
  Read,
  // Usage only. Keep the namespace and the original `[key]` in generated code.
  Computed(#[cacheable(with=AsPreset)] Atom),
  MemberWrite,
  ComputedWrite(Box<ComputedWrite>),
  BindingWrite {
    write_only: bool,
    inferred_class: Option<DependencyRange>,
  },
  Assignment {
    op: LogicalAssignment,
    tail: DependencyRange,
    infer_name: bool,
  },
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
  space_safe: bool,
  range: DependencyRange,
  #[cacheable(with=AsVec<AsPreset>)]
  ids: Box<[Atom]>,
  pub(crate) access: ImportAccess,
  call: bool,
  direct_import: bool,
  used_by_exports: Option<Arc<UsedByExports>>,
  #[cacheable(with=AsOption<AsCacheable>)]
  branch_guard: Option<DependencyBranchGuard>,
  #[cacheable(with=AsOption<AsInner>)]
  referenced_properties_in_destructuring: Option<Box<DestructuringAssignmentProperties>>,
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
    space_safe: bool,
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
      space_safe,
      range,
      ids: ids.into_boxed_slice(),
      access: ImportAccess::Read,
      call,
      direct_import,
      export_presence_mode,
      used_by_exports: None,
      branch_guard: None,
      evaluated_in_operator: false,
      namespace_object_as_context: false,
      ns_access,
      referenced_properties_in_destructuring: referenced_properties_in_destructuring.map(Box::new),
      phase,
      attributes,
      resource_identifier,
      loc,
    }
  }

  // A plain assignment never reads the old value. Keep real ESM references
  // so non-concatenated modules can write to the native read-only property.
  fn setter_only(&self, mg: &ModuleGraph) -> bool {
    matches!(
      self.access,
      ImportAccess::BindingWrite {
        write_only: true,
        ..
      }
    ) && mg
      .get_module_by_dependency_id(&self.id)
      .is_some_and(|m| !m.build_meta().esm())
  }

  fn computed_export_this_free(
    &self,
    name: &Atom,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports: &ExportsInfoArtifact,
  ) -> Option<bool> {
    let mut module = module_graph.get_module_by_dependency_id(&self.id)?;
    let mut info = exports
      .get_exports_info_data(&module.identifier())
      .named_exports(name)?;
    module_graph_cache.cached_esm_export_this_free(info.id(), || {
      // A CommonJS getter anywhere in the chain can observe other properties.
      let mut seen = FxHashSet::default();
      while module.build_meta().esm() && matches!(info.provided(), Some(ExportProvided::Provided)) {
        if info.terminal_binding() {
          // DefinePlugin can introduce receiver uses or binding writes after AST analysis.
          return Some(
            info.this_free()
              && !module
                .build_info()
                .value_dependencies
                .keys()
                .any(|key| key.starts_with(VALUE_DEP_PREFIX)),
          );
        }
        if info.target().len() != 1 || !seen.insert(info.id()) {
          break;
        }
        let target = info.target().values().next()?;
        let [name] = target.export.as_deref()? else {
          break;
        };
        module = module_graph.get_module_by_dependency_id(&target.dependency?)?;
        info = exports
          .get_exports_info_data(&module.identifier())
          .named_exports(name)?;
      }
      None
    })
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
      .map_or(self.ids.as_ref(), |meta| meta.ids.as_slice())
  }

  pub(crate) fn is_member_write(&self) -> bool {
    matches!(self.access, ImportAccess::MemberWrite)
  }

  // A write to an exported object's property is an ordinary object access.
  // Only a namespace reference needs to retain the final property as an lvalue.
  fn namespace_write_target<'a>(
    &self,
    ids: &[Atom],
    mg: &'a ModuleGraph,
    exports: &ExportsInfoArtifact,
  ) -> Option<&'a ModuleGraphConnection> {
    let receiver = match self.access {
      ImportAccess::MemberWrite => ids.split_last()?.1,
      ImportAccess::ComputedWrite(_) => ids,
      _ => return None,
    };
    let connection = mg.connection_by_dependency_id(&self.id)?;
    let Some((name, prefix)) = receiver.split_last() else {
      return Some(connection);
    };
    // Look up the receiver itself. Walking through the final `default` of a
    // fake namespace would conflate it with the namespace's mutable value.
    let info = exports
      .get_exports_info_data(connection.module_identifier())
      .get_nested_exports_info(exports, Some(prefix))?
      .named_exports(name)?;
    if let Some(GetTargetResult::Target(target)) = get_target(info, mg, exports, &|_| true)
      && target.export.is_none()
      // A CommonJS re-export of require() also has no export path.
      && matches!(
        mg.dependency_by_id(&target.dependency).dependency_type(),
        DependencyType::EsmExportImportedSpecifier
      )
    {
      return mg.connection_by_dependency_id(&target.dependency);
    }
    None
  }

  pub fn imported_name(&self) -> &Atom {
    self.ids.first().unwrap_or(&self.name)
  }

  pub fn get_referenced_exports_in_destructuring(
    &self,
    ids: Option<&[Atom]>,
  ) -> Vec<ReferencedExport> {
    if let Some(referenced_properties) = &self.referenced_properties_in_destructuring {
      let prefix = ids.unwrap_or_default();
      let mut refs = Vec::new();
      referenced_properties.traverse_on_leaf(&mut |stack| {
        // Keep short paths inline. Longer paths reuse the Vec allocation.
        let name = match (prefix, stack.as_slice()) {
          ([], [prop]) => smallvec![prop.id.clone()],
          ([], [parent, prop]) => smallvec![parent.id.clone(), prop.id.clone()],
          ([id], [prop]) => smallvec![id.clone(), prop.id.clone()],
          _ => {
            let mut name = Vec::with_capacity(prefix.len() + stack.len());
            name.extend_from_slice(prefix);
            name.extend(stack.iter().map(|p| p.id.clone()));
            ReferencedExportPath::from_vec(name)
          }
        };
        // Destructuring references cannot be inlined.
        refs.push(
          ReferencedExport::from(name)
            .with_can_inline(false)
            .with_ns_access(self.ns_access),
        );
      });
      refs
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
    _module_chain: &mut SsoHashSet<ModuleIdentifier>,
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
    if self.setter_only(module_graph) {
      return rspack_core::create_no_exports_referenced();
    }
    let mut ids = self.get_ids(module_graph);
    // namespace import
    if ids.is_empty() {
      let computed = match &self.access {
        ImportAccess::Computed(name) => Some(name),
        ImportAccess::ComputedWrite(write) => write.name.as_ref(),
        _ => None,
      };
      if let Some(name) = computed
        && let Some(this_free) = self.computed_export_this_free(
          name,
          module_graph,
          module_graph_cache,
          exports_info_artifact,
        )
        && (!self.namespace_object_as_context || this_free)
      {
        return vec![
          ReferencedExport::from(name)
            .with_can_mangle(false)
            .with_can_inline(false)
            .with_ns_access(true),
        ];
      }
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

    // For a computed write these IDs only name the receiver, which can be mangled.
    let namespace_write = self.is_member_write()
      && self
        .namespace_write_target(ids, module_graph, exports_info_artifact)
        .is_some();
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

    if namespace_write {
      // The receiver and property can be renamed, but writes need an lvalue.
      return vec![
        ReferencedExport::from(ids)
          .with_can_inline(false)
          .with_ns_access(true),
      ];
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
    match self.ids.as_ref() {
      [] => ForwardId::All,
      [_] if self.namespace_object_as_context => ForwardId::All,
      [first, ..] => ForwardId::Id(first.clone()),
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
      Some(ESM_IMPORT_SPECIFIER_DEPENDENCY_CONDITION.clone()),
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
      let flags = ModuleReferenceFlags {
        asi_safe: Some(asi_safe),
        deferred_import: dep.phase.is_defer(),
        ..Default::default()
      };
      if ids.is_empty() {
        scope.create_module_reference(con.module_identifier(), ids, flags)
      } else if dep.namespace_object_as_context
        // Inactive connections only reach here for inlined exports
        && target_active
        && let Some((last, receiver_ids)) = ids.split_last()
      {
        scope.create_module_reference(con.module_identifier(), receiver_ids, flags)
          + property_access(std::slice::from_ref(last), 0).as_str()
      } else {
        scope.create_module_reference(
          con.module_identifier(),
          ids,
          ModuleReferenceFlags {
            call: dep.call,
            direct_import: dep.direct_import,
            this_free: dep.is_this_free_call(ids, compilation),
            ..flags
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
        Some(&import_var),
        code_generatable_context,
      );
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

    if dep.evaluated_in_operator {
      return self.render_evaluated_in_operator(
        ids,
        dep,
        connection,
        target_active,
        source,
        code_generatable_context,
      );
    }

    let exports = &compilation.exports_info_artifact;
    let namespace = dep
      .namespace_write_target(ids, module_graph, exports)
      .map(|target| {
        // Interop depends on the module creating the namespace, possibly a re-export.
        let exports_type = get_exports_type(
          module_graph,
          &compilation.module_graph_cache_artifact,
          exports,
          &target.dependency_id,
          module_graph
            .get_parent_module(&target.dependency_id)
            .expect("namespace import should have a parent"),
        );
        (target, exports_type)
      });
    let property = namespace
      .filter(|_| dep.is_member_write())
      .zip(ids.split_last());
    let code_ids = property.map_or(ids, |(_, (_, receiver))| receiver);
    let prefix = if dep.asi_safe || dep.shorthand {
      ""
    } else {
      ";"
    };
    let setter_only = dep.setter_only(module_graph);
    let export_expr = if setter_only {
      String::new()
    } else {
      self.get_code_for_ids(
        code_ids,
        dep,
        connection,
        dep.asi_safe
          || namespace.is_some()
          || matches!(
            dep.access,
            ImportAccess::BindingWrite { .. } | ImportAccess::Assignment { .. }
          ),
        target_active,
        code_generatable_context,
      )
    };

    // Outside concatenation a real ESM export is already a read-only property.
    // Inlined values, bare namespaces and interop expressions still need a setter.
    let is_read_only_property = || {
      let ([name], Some(module)) = (ids, module_graph.get_module_by_dependency_id(&dep.id)) else {
        return false;
      };
      let info = compilation
        .exports_info_artifact
        .get_exports_info_data(&module.identifier())
        .get_read_only_export_info(name);
      code_generatable_context.module.build_info().strict
        && module.build_meta().esm()
        && !code_generatable_context
          .concatenation_scope
          .as_ref()
          .is_some_and(|scope| scope.is_module_in_scope(&module.identifier()))
        && matches!(info.provided(), Some(ExportProvided::Provided))
        && matches!(
          info.get_used_name(Some(name), runtime),
          Some(UsedNameItem::Str(_))
        )
    };
    let export_expr = match &dep.access {
      ImportAccess::Assignment {
        op,
        tail,
        infer_name,
      } => {
        let op = match op {
          LogicalAssignment::And => "&&",
          LogicalAssignment::Or => "||",
          LogicalAssignment::Nullish => "??",
        };
        let name = &dep.name;
        let head = if is_read_only_property() {
          format!("{prefix}({export_expr} {op}= (")
        } else {
          // Only create the setter when the logical assignment actually writes.
          format!(
            "{prefix}{export_expr} {op} (({{ set {name}(_) {{ {THROW_READ_ONLY} }} }}).{name} = ("
          )
        };
        if *infer_name {
          // A computed key preserves an anonymous class's inferred name in
          // static initializers without introducing a new binding in its body.
          let key = json_stringify_str(&dep.name);
          source.replace(tail.start, tail.end, format!("}})[{key}])"), None);
          format!("{head}{{[{key}]: ")
        } else {
          source.replace_static(tail.start, tail.end, "))", None);
          head
        }
      }
      ImportAccess::BindingWrite {
        inferred_class,
        write_only,
      } => {
        if let Some(range) = inferred_class {
          let key = json_stringify_str(&dep.name);
          source.insert(range.start, format!("({{[{key}]: "), None);
          source.insert(range.end, format!("}})[{key}]"), None);
        }
        if is_read_only_property() {
          export_expr
        } else if *write_only {
          let name = &dep.name;
          format!("{prefix}({{ set {name}(_) {{ {THROW_READ_ONLY} }} }}).{name}")
        } else {
          let name = &dep.name;
          format!(
            "{prefix}({{ get {name}() {{ return {export_expr}; }}, set {name}(_) {{ {THROW_READ_ONLY} }} }}).{name}"
          )
        }
      }
      ImportAccess::ComputedWrite(write)
        if let Some((target, exports_type)) = namespace
          && write.needs_setter(target, exports_type, code_generatable_context) =>
      {
        // Share the accessors. Initialize on first use since a concatenated
        // cycle can call a hoisted function before this module executes.
        let helper = &write.helper;
        code_generatable_context.init_fragments.push(
          NormalInitFragment::new(
            format!(
              "function {helper}(ns, key) {{\n\
               function Ref(ns, key) {{ this.ns = ns; this.key = key; }}\n\
               Ref.prototype = {{ ns: 0, key: 0, get value() {{ return this.ns[this.key]; }}, \
               set value(_) {{ this.key in {{}}; {THROW_READ_ONLY} }} }};\n\
               {helper} = Ref; return new Ref(ns, key);\n}}\n"
            ),
            InitFragmentStage::StageConstants,
            0,
            InitFragmentKey::Const(helper.to_string()),
            None,
          )
          .with_top_level_decl_symbols(vec![helper.clone()])
          .boxed(),
        );
        // Argument position preserves anonymous class names. PutValue performs
        // ToPropertyKey again after the RHS, via `in` in the setter above.
        source.replace(
          write.member.start,
          write.key.start,
          format!("{prefix}(new {helper}({export_expr}, ("),
          None,
        );
        source.replace_static(write.key.end, write.member.end, "))).value", None);
        return;
      }
      ImportAccess::MemberWrite if let Some(((target, exports_type), (name, _))) = property => {
        let info = exports
          .get_exports_info_data(target.module_identifier())
          .get_read_only_export_info(name);
        // A synthetic default is added by interop and has no mangled name.
        let synthetic_default =
          name == "default" && !matches!(exports_type, ExportsType::Namespace);
        let missing = !synthetic_default
          && (matches!(exports_type, ExportsType::DefaultOnly)
            || matches!(info.provided(), Some(ExportProvided::NotProvided)));
        let property_name = match info.used_name() {
          Some(UsedNameItem::Str(used)) if !missing && !synthetic_default => used,
          _ => name,
        };
        let property = property_access(std::slice::from_ref(property_name), 0);
        if missing {
          // Runtime namespace objects can be extensible when a missing export
          // only generates a warning. Writes still fail and delete succeeds.
          let key = json_stringify_str(name);
          format!("{prefix}({export_expr}, {{ set [{key}](_) {{ {THROW_READ_ONLY} }} }}){property}")
        } else {
          format!("{prefix}{export_expr}{property}")
        }
      }
      _ => export_expr,
    };

    if dep.shorthand {
      source.insert(dep.range.end, format!(": {export_expr}"), None);
    } else {
      let export_expr = if dep.space_safe {
        export_expr
      } else {
        format!(" {export_expr}")
      };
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

static ESM_IMPORT_SPECIFIER_DEPENDENCY_CONDITION: LazyLock<DependencyCondition> =
  LazyLock::new(|| DependencyCondition::new(ESMImportSpecifierDependencyCondition));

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
