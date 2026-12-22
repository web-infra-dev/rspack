use std::sync::{Arc, LazyLock};

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsInner, AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, Compilation, ConnectionState, DependenciesBlock, Dependency,
  DependencyCategory, DependencyCodeGeneration, DependencyCondition, DependencyConditionFn,
  DependencyDiagnosticsContext, DependencyId, DependencyLocation, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, ExportPresenceMode, ExportProvided,
  ExportsInfoArtifact, ExportsType, ForwardId, ImportAttributes, ImportPhase, ImportUsage,
  InitFragmentExt, InitFragmentKey, InitFragmentStage, JavascriptParserOptions, Module,
  ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier,
  ModuleReferenceFlags, NormalInitFragment, ReferencedExport, ReferencedExportPath,
  ResourceIdentifier, RuntimeCondition, RuntimeSpec, SideEffectsStateArtifact, TemplateContext,
  TemplateReplaceSource, UsedByExports, UsedName, UsedNamePath, create_exports_object_referenced,
  is_constant_export, is_this_free_export, property_access, should_reference_call_receiver,
  to_identifier, to_normal_comment,
};
use rspack_error::Diagnostic;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::{concat_string, json_stringify_str};
use rustc_hash::{FxHashMap, FxHashSet};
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
  // Usage only. Keep the namespace and the original `[key]` in generated code.
  #[cacheable(with=AsOption<AsPreset>)]
  pub(crate) computed_export: Option<Atom>,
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
  pub capturable: bool,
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
      computed_export: None,
      call,
      direct_import,
      export_presence_mode,
      used_by_exports: None,
      branch_guard: None,
      evaluated_in_operator: false,
      namespace_object_as_context: false,
      capturable: false,
      ns_access,
      referenced_properties_in_destructuring: referenced_properties_in_destructuring.map(Box::new),
      phase,
      attributes,
      resource_identifier,
      loc,
    }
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

  fn reads_constant_export(&self, ids: &[Atom], compilation: &Compilation) -> bool {
    if !self.capturable
      || self.namespace_object_as_context
      || compilation.hot
      || compilation.circular_modules.modules().is_none()
      || self.phase != ImportPhase::Evaluation
    {
      return false;
    }
    let Some(name) = ids.first() else {
      return false;
    };
    let module_graph = compilation.get_module_graph();
    let Some(target) = module_graph.module_identifier_by_dependency_id(&self.id) else {
      return false;
    };
    let exports_info_artifact = &compilation.exports_info_artifact;
    let observes_receiver = self.call
      && !self.direct_import
      && ids.len() == 1
      && !is_this_free_export(
        exports_info_artifact.get_exports_info_data(target),
        ids,
        module_graph,
        exports_info_artifact,
      );
    !observes_receiver
      && is_constant_export(target, name, module_graph, exports_info_artifact)
      && module_graph
        .get_parent_module(&self.id)
        .and_then(|module| module_graph.module_by_identifier(module))
        .is_some_and(|module| !module.build_info().mutated_bindings.contains(&self.name))
  }

  fn captured_import<'a>(
    &self,
    ids: &[Atom],
    compilation: &'a Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Option<(&'a ModuleIdentifier, UsedNamePath)> {
    let name = ids.first()?;
    if to_identifier(name) != name.as_str()
      || !self.reads_constant_export(ids, compilation)
      || !self.reads_acyclic_module(compilation)
    {
      return None;
    }
    let target = compilation
      .get_module_graph()
      .module_identifier_by_dependency_id(&self.id)?;
    match compilation
      .exports_info_artifact
      .get_exports_info_data(target)
      .get_used_name(&compilation.exports_info_artifact, runtime, ids)?
    {
      UsedName::Normal(used_name) => Some((target, used_name)),
      UsedName::Inlined(_) => None,
    }
  }

  fn reads_acyclic_module(&self, compilation: &Compilation) -> bool {
    compilation
      .get_module_graph()
      .module_identifier_by_dependency_id(&self.id)
      .is_some_and(|module| compilation.is_acyclic_module(module))
  }

  pub fn get_ids<'a>(&'a self, mg: &'a ModuleGraph) -> &'a [Atom] {
    mg.get_dep_meta_if_existing(&self.id)
      .map_or(self.ids.as_ref(), |meta| meta.ids.as_slice())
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
      // A namespace write must retain the property used by the generated access.
      let namespace_write = self.namespace_object_as_context && !self.call;
      vec![
        ReferencedExport::from(v)
          .with_can_mangle(!namespace_write)
          .with_can_inline(!self.phase.is_defer() && !namespace_write)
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
    let mut ids = self.get_ids(module_graph);
    // namespace import
    if ids.is_empty() {
      if let Some(name) = &self.computed_export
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
    match self.ids.as_ref() {
      [] => ForwardId::All,
      [_] if self.call && self.namespace_object_as_context => ForwardId::All,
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
    if self.reads_constant_export(ids, compilation) {
      "capture".hash(hasher);
      self.range.hash(hasher);
      ids.hash(hasher);
      self.reads_acyclic_module(compilation).hash(hasher);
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
            capture: dep.reads_constant_export(ids, compilation),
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
      let runtime_condition = esm_import_dependency_apply(
        dep,
        dep.source_order,
        dep.phase,
        Some(&import_var),
        code_generatable_context,
      );
      if matches!(runtime_condition, RuntimeCondition::Boolean(true))
        && let Some(captured) = self.capture_import(
          ids,
          dep,
          &import_var,
          asi_safe,
          this_free,
          code_generatable_context,
        )
      {
        return captured;
      }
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

  fn capture_import(
    &self,
    ids: &[Atom],
    dep: &ESMImportSpecifierDependency,
    import_var: &str,
    asi_safe: bool,
    this_free: bool,
    code_generatable_context: &mut TemplateContext,
  ) -> Option<String> {
    let TemplateContext {
      compilation,
      module,
      runtime,
      init_fragments,
      captured_imports,
      ..
    } = code_generatable_context;
    let (target, used_name) = dep.captured_import(ids, compilation, *runtime)?;
    let (name, (used, members)) = (ids.first()?, used_name.split_first()?);
    let captured_imports = captured_imports
      .get_or_insert_with(|| collect_captured_imports(*module, compilation, *runtime));
    if !captured_imports.contains(&(*target, name.clone())) {
      return None;
    }
    let captured = concat_string!(import_var, "__", name);
    let comment = if used == name {
      String::new()
    } else {
      to_normal_comment(&property_access(std::slice::from_ref(name), 0))
    };
    let content = concat_string!(
      "var ",
      captured,
      " = ",
      import_var,
      comment,
      property_access(std::slice::from_ref(used), 0),
      ";\n"
    );
    let stage = if ModuleGraph::is_async(&compilation.async_modules_artifact, target) {
      InitFragmentStage::StageAsyncESMImports
    } else {
      InitFragmentStage::StageESMImports
    };
    init_fragments.push(
      NormalInitFragment::new(
        content,
        stage,
        dep.source_order,
        InitFragmentKey::Const(captured.clone()),
        None,
      )
      .boxed(),
    );
    let access = captured + property_access(members, 0).as_str();
    if members.is_empty() || !dep.call || !dep.direct_import || this_free {
      return Some(access);
    }
    let prefix = if dep.shorthand || asi_safe {
      "(0,"
    } else {
      ";(0,"
    };
    Some(concat_string!(prefix, access, ")"))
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

fn collect_captured_imports(
  module: &dyn Module,
  compilation: &Compilation,
  runtime: Option<&RuntimeSpec>,
) -> FxHashSet<(ModuleIdentifier, Atom)> {
  let module_graph = compilation.get_module_graph();
  let mut usages = FxHashMap::<(ModuleIdentifier, Atom), ImportUsage>::default();
  for dependency in module.get_dependencies() {
    let Some(dependency) = dependency.downcast_ref::<ESMImportSpecifierDependency>() else {
      continue;
    };
    let ids = dependency.get_ids(module_graph);
    let Some((target, _)) = dependency.captured_import(ids, compilation, runtime) else {
      continue;
    };
    let needs_receiver_guard = dependency.call
      && dependency.direct_import
      && !dependency.is_this_free_call(ids, compilation);
    usages
      .entry((*target, ids[0].clone()))
      .or_default()
      .add(needs_receiver_guard);
  }
  usages
    .into_iter()
    .filter(|(_, usage)| usage.is_worth_capturing())
    .map(|(import, _)| import)
    .collect()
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
