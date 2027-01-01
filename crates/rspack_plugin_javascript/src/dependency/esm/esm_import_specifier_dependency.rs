use std::sync::{Arc, LazyLock};

use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsInner, AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, ConnectionState, Dependency, DependencyCategory, DependencyCodeGeneration,
  DependencyCondition, DependencyConditionFn, DependencyDiagnosticsContext, DependencyId,
  DependencyLocation, DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType,
  ExportPresenceMode, ExportProvided, ExportsInfoArtifact, ExportsInfoData, ExportsType, ForwardId,
  ImportAttributes, ImportPhase, JavascriptParserOptions, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier, ModuleReferenceFlags,
  ReferencedExport, ReferencedExportFlags, ReferencedExportPath, ResourceIdentifier, RuntimeSpec,
  RuntimeSpecRef, SideEffectsStateArtifact, TemplateContext, TemplateReplaceSource, UsedByExports,
  UsedByExportsCondition, UsedName, could_be_thenable, is_this_free_export, property_access,
  should_reference_call_receiver, to_normal_comment,
};
use rspack_error::Diagnostic;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::{concat_string, json_stringify_str};
use rustc_hash::FxHashSet;
use smallvec::smallvec;

use super::esm_import_dependency::{
  apply_active_esm_import, esm_import_dependency_get_linking_error, inlined_import_state,
  last_import_evaluates_target,
};
use crate::{
  Atom, connection_active_inline_value_for_esm_import_specifier, connection_active_used_by_exports,
  define_plugin::VALUE_DEP_PREFIX,
  dependency::{
    DependencyBranchGuard, DependencyReferencedExports, compose_dependency_condition,
    default_import_in_operator, is_dependency_export_presence_guarded,
  },
  is_export_inlined,
  visitors::{AtomMembers, DestructuringAssignmentProperties},
};

#[cacheable]
#[derive(Debug)]
pub(super) enum ImportIds {
  Single(#[cacheable(with=AsPreset)] Atom),
  Other(#[cacheable(with=AsVec<AsPreset>)] Box<[Atom]>),
}

impl ImportIds {
  pub(super) fn new(mut ids: AtomMembers) -> Self {
    if ids.len() == 1 {
      return Self::Single(ids.remove(0));
    }
    // Box a full inline pair directly. Going through Vec would allocate spare
    // capacity and immediately shrink it again.
    Self::Other(match ids.into_inner() {
      Ok(pair) => Box::new(pair),
      Err(ids) => ids.into_boxed_slice(),
    })
  }

  pub(super) fn as_slice(&self) -> &[Atom] {
    match self {
      Self::Single(id) => std::slice::from_ref(id),
      Self::Other(ids) => ids,
    }
  }
}

/// Rare import metadata kept off the common dependency allocation.
#[cacheable]
#[derive(Debug, Default)]
struct ImportSpecifierExtras {
  // Usage only. Keep the namespace and the original `[key]` in generated code.
  #[cacheable(with=AsOption<AsPreset>)]
  computed_export: Option<Atom>,
  #[cacheable(with=AsOption<AsCacheable>)]
  branch_guard: Option<DependencyBranchGuard>,
  attributes: Option<ImportAttributes>,
  referenced_properties: Option<DestructuringAssignmentProperties>,
  // The namespace access still runs when the local default binding is unused.
  destructured_default_usage: Option<Arc<UsedByExports>>,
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
  ids: ImportIds,
  call: bool,
  direct_import: bool,
  used_by_exports: Option<Arc<UsedByExports>>,
  #[cacheable(with=AsOption<AsInner>)]
  extras: Option<Box<ImportSpecifierExtras>>,
  resource_identifier: ResourceIdentifier,
  export_presence_mode: ExportPresenceMode,
  phase: ImportPhase,
  pub evaluated_in_operator: bool,
  loc: Option<DependencyLocation>,
  pub namespace_object_as_context: bool,
  pub optional_member_call: bool,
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
    ids: impl Into<AtomMembers>,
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
      ids: ImportIds::new(ids.into()),
      call,
      direct_import,
      export_presence_mode,
      used_by_exports: None,
      evaluated_in_operator: false,
      namespace_object_as_context: false,
      optional_member_call: false,
      ns_access,
      extras: (attributes.is_some() || referenced_properties_in_destructuring.is_some()).then(
        || {
          Box::new(ImportSpecifierExtras {
            attributes,
            referenced_properties: referenced_properties_in_destructuring,
            ..Default::default()
          })
        },
      ),
      phase,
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

  fn is_this_free_call<'a>(
    &self,
    ids: &[Atom],
    compilation: &rspack_core::Compilation,
    get_exports_info: impl FnOnce() -> Option<&'a ExportsInfoData>,
  ) -> bool {
    if compilation.hot || !self.call || !self.direct_import {
      return false;
    }
    get_exports_info().is_some_and(|exports_info| {
      is_this_free_export(
        exports_info,
        ids,
        compilation.get_module_graph(),
        &compilation.exports_info_artifact,
      )
    })
  }

  pub fn get_ids<'a>(&'a self, mg: &'a ModuleGraph) -> &'a [Atom] {
    mg.get_dep_meta_if_existing(&self.id)
      .map_or(self.ids.as_slice(), |meta| meta.ids.as_slice())
  }

  pub fn imported_name(&self) -> &Atom {
    self.ids.as_slice().first().unwrap_or(&self.name)
  }

  fn destructuring_properties(&self) -> Option<&DestructuringAssignmentProperties> {
    self.extras.as_ref()?.referenced_properties.as_ref()
  }

  /// Whether the import is destructured after an `await`, which reads its `then`.
  pub fn is_awaited(&self) -> bool {
    self
      .destructuring_properties()
      .is_some_and(|properties| properties.awaited())
  }

  pub fn get_referenced_exports_in_destructuring(
    &self,
    ids: Option<&[Atom]>,
  ) -> Vec<ReferencedExport> {
    self.referenced_exports_in_destructuring(ids).into_vec()
  }

  /// For destructuring, use the import path as a prefix for each leaf.
  /// Without destructuring, keep the path itself or reference the entire
  /// exports object if the import has no path.
  fn referenced_exports_in_destructuring<'a>(
    &'a self,
    ids: Option<&'a [Atom]>,
  ) -> DependencyReferencedExports<'a> {
    if let Some(referenced_properties) = self.destructuring_properties() {
      let prefix = ids.unwrap_or_default();
      let mut properties = referenced_properties.iter();
      let top_level_count = properties.size_hint().0;
      let mut flags = ReferencedExportFlags::CAN_MANGLE;
      flags.set(ReferencedExportFlags::NS_ACCESS, self.ns_access);
      if prefix.is_empty()
        && let (Some(prop), None) = (properties.next(), properties.next())
        && prop.pattern.is_none()
      {
        return DependencyReferencedExports::Single(std::slice::from_ref(&prop.id), flags);
      }
      // A single property can yield multiple leaves. Keep Vec's initial
      // growth for small patterns so the second leaf needn't reallocate.
      let mut refs = if top_level_count < 4 {
        Vec::new()
      } else {
        Vec::with_capacity(top_level_count)
      };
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
        refs.push(ReferencedExport { name, flags });
      });
      // An empty pattern (`const {} = imported`) still reads and coerces the
      // imported value, so the import itself is referenced, but no property of it.
      if refs.is_empty()
        && let Some(ids) = ids
      {
        return DependencyReferencedExports::Single(
          ids,
          flags | ReferencedExportFlags::ONLY_PROPERTIES,
        );
      }
      DependencyReferencedExports::List(refs)
    } else if let Some(v) = ids {
      // A namespace write must retain the property used by the generated access.
      let namespace_write = self.namespace_object_as_context && !self.call;
      let mut flags = ReferencedExportFlags::default();
      flags.set(ReferencedExportFlags::CAN_MANGLE, !namespace_write);
      flags.set(
        ReferencedExportFlags::CAN_INLINE,
        !self.phase.is_defer() && !namespace_write,
      );
      flags.set(ReferencedExportFlags::NS_ACCESS, self.ns_access);
      DependencyReferencedExports::Single(v, flags)
    } else {
      DependencyReferencedExports::Single(&[], ReferencedExportFlags::default())
    }
  }

  /// `const { a } = await imported` reads `imported.then` before `a`, and a
  /// callable `then` receives `imported` as its receiver. So the import is also
  /// referenced as a whole unless it is known not to be a thenable.
  fn referenced_exports_in_awaitable_destructuring<'a>(
    &'a self,
    module_graph: &ModuleGraph,
    exports_info_artifact: &ExportsInfoArtifact,
    ids: Option<&'a [Atom]>,
  ) -> DependencyReferencedExports<'a> {
    if self.is_awaited()
      && let Some(module) = module_graph.module_identifier_by_dependency_id(&self.id)
      && could_be_thenable(
        exports_info_artifact.get_exports_info_data(module),
        ids.unwrap_or_default(),
        module_graph,
        exports_info_artifact,
      )
    {
      // The whole import doesn't cover names that only a dynamic `export *` could
      // provide, so the ones that are read stay referenced.
      let mut exports = self.get_referenced_exports_in_destructuring(ids);
      exports.push(
        ReferencedExport::from(ids.unwrap_or_default())
          .with_can_inline(false)
          .with_ns_access(self.ns_access),
      );
      return DependencyReferencedExports::List(exports);
    }
    self.referenced_exports_in_destructuring(ids)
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

  pub(crate) fn set_computed_export(&mut self, name: Atom) {
    self.extras.get_or_insert_default().computed_export = Some(name);
  }

  pub(crate) fn set_destructured_default_usage(&mut self, usage: Arc<UsedByExports>) {
    self
      .extras
      .get_or_insert_default()
      .destructured_default_usage = Some(usage);
  }

  fn branch_guard(&self) -> Option<&DependencyBranchGuard> {
    self.extras.as_ref()?.branch_guard.as_ref()
  }

  pub fn set_branch_guard(&mut self, guard: DependencyBranchGuard) {
    let extras = self.extras.get_or_insert_default();
    extras.branch_guard = Some(match extras.branch_guard.take() {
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
    self.extras.as_ref()?.attributes.as_ref()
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

    if let Some(branch_guard) = self.branch_guard()
      && is_dependency_export_presence_guarded(branch_guard, self, module_graph)
    {
      return None;
    }

    let ids = self.get_ids(module_graph);
    let ids = if self.optional_member_call {
      &ids[..ids.len().saturating_sub(1)]
    } else {
      ids
    };
    if let Some(diagnostic) = esm_import_dependency_get_linking_error(
      self,
      module,
      ids,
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
    runtime: Option<RuntimeSpecRef<'_>>,
  ) -> Vec<ReferencedExport> {
    self
      .referenced_exports(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        runtime.map(|r| r.spec),
      )
      .into_vec()
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }

  fn forward_id(&self) -> ForwardId {
    match self.ids.as_slice() {
      [] => ForwardId::All,
      [_] if self.call && self.namespace_object_as_context => ForwardId::All,
      [first, ..] => ForwardId::Id(first.clone()),
    }
  }
}

impl ESMImportSpecifierDependency {
  /// Share path resolution with the public dependency API while borrowing
  /// single paths during usage analysis.
  #[inline]
  pub(crate) fn referenced_exports<'a>(
    &'a self,
    module_graph: &'a ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
  ) -> DependencyReferencedExports<'a> {
    let mut ids = self.get_ids(module_graph);
    // namespace import
    if ids.is_empty() {
      if let Some(name) = self
        .extras
        .as_ref()
        .and_then(|e| e.computed_export.as_ref())
        && let Some(this_free) = self.computed_export_this_free(
          name,
          module_graph,
          module_graph_cache,
          exports_info_artifact,
        )
        && (!self.namespace_object_as_context || this_free)
      {
        return DependencyReferencedExports::Single(
          std::slice::from_ref(name),
          ReferencedExportFlags::NS_ACCESS,
        );
      }
      let Some(usage) = self
        .extras
        .as_ref()
        .and_then(|e| e.destructured_default_usage.as_deref())
      else {
        return self.referenced_exports_in_awaitable_destructuring(
          module_graph,
          exports_info_artifact,
          None,
        );
      };
      if let Some(connection) = module_graph.connection_by_dependency_id(&self.id)
        && !connection_active_used_by_exports(
          connection,
          runtime,
          module_graph,
          exports_info_artifact,
          Some(usage),
        )
      {
        return self.referenced_exports_in_awaitable_destructuring(
          module_graph,
          exports_info_artifact,
          None,
        );
      }
    } else if ids[0] != "default" && (!self.call || self.direct_import) {
      return self.referenced_exports_in_awaitable_destructuring(
        module_graph,
        exports_info_artifact,
        Some(ids),
      );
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

    if ids.is_empty() {
      // Like ns.default, a destructured synthetic default exposes the whole exports object.
      return match exports_type {
        ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
          DependencyReferencedExports::Single(&[], ReferencedExportFlags::default())
        }
        _ => self.referenced_exports_in_awaitable_destructuring(
          module_graph,
          exports_info_artifact,
          None,
        ),
      };
    }

    if ids[0] == "default" {
      match exports_type {
        ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
          if ids.len() == 1 {
            return self.referenced_exports_in_awaitable_destructuring(
              module_graph,
              exports_info_artifact,
              None,
            );
          }
          ids = &ids[1..];
        }
        ExportsType::Dynamic => {
          return DependencyReferencedExports::Single(&[], ReferencedExportFlags::default());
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
        return DependencyReferencedExports::Single(&[], ReferencedExportFlags::default());
      }
    }
    self.referenced_exports_in_awaitable_destructuring(
      module_graph,
      exports_info_artifact,
      Some(ids),
    )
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
      self.branch_guard(),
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
    let Some(module_id) = module_graph
      .module_identifier_by_dependency_id(&self.id)
      .filter(|id| module_graph.module_by_identifier(id).is_some())
    else {
      return;
    };
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(module_id);
    if self.is_this_free_call(ids, compilation, || Some(exports_info)) {
      self.range.hash(hasher);
      ids.hash(hasher);
      true.hash(hasher);
    }
    if let Some(inlined) =
      exports_info.get_inlined_used_name(&compilation.exports_info_artifact, runtime, ids)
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
    let get_exports_info = || {
      connection.map(|con| {
        compilation
          .exports_info_artifact
          .get_exports_info_data(con.module_identifier())
      })
    };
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
            this_free: dep.is_this_free_call(ids, compilation, get_exports_info),
            ..flags
          },
        )
      }
    } else {
      let mg = compilation.get_module_graph();
      let target_module =
        connection.and_then(|con| mg.module_by_identifier(con.module_identifier()));
      let import_var = compilation.get_import_var(
        code_generatable_context.module.identifier(),
        target_module,
        dep.user_request(),
        dep.phase,
        code_generatable_context.runtime,
      );
      let this_free = dep.is_this_free_call(ids, compilation, get_exports_info);
      if target_active {
        apply_active_esm_import(
          dep,
          dep.source_order,
          dep.phase,
          Some(&import_var),
          connection,
          target_module,
          code_generatable_context,
        );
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
        target_module,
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
          default_import_in_operator(
            module,
            exports_info,
            &compilation.exports_info_artifact,
            &ids[1..],
          )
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
        let used_name_ids = if matches!(
          exports_type,
          ExportsType::DefaultOnly | ExportsType::DefaultWithNamed
        ) && first == "default"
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
          concat_string!(json_stringify_str(used_name.as_str()), " in ", code),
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
    let target_active = if let Some(con) = connection {
      let inlined = || {
        is_export_inlined(
          &compilation.exports_info_artifact,
          con.module_identifier(),
          ids,
          runtime,
        )
      };
      // An unconditional import already evaluates the target for subsequent
      // inlined reads. Render just the literal without rescanning used_by_exports.
      if code_generatable_context.concatenation_scope.is_none()
        && dep.phase == ImportPhase::Evaluation
        && !compilation.hot
        && runtime.is_none_or(|r| r.len() == 1)
        && module_graph.get_dep_meta_if_existing(&dep.id).is_some()
        && last_import_evaluates_target(
          code_generatable_context,
          dep.source_order,
          *con.module_identifier(),
        )
        && inlined()
      {
        false
      } else {
        let active = con.is_target_active(
          module_graph,
          runtime,
          &compilation.module_graph_cache_artifact,
          &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          &compilation.exports_info_artifact,
        );
        if !active && !inlined() {
          return;
        }
        active
      }
    } else {
      true
    };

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
      source.insert(dep.range.end, concat_string!(": ", export_expr), None);
    } else {
      let export_expr = if dep.space_safe {
        export_expr
      } else {
        format!(" {export_expr}")
      };
      source.replace(dep.range.start, dep.range.end, export_expr, None);
    }

    if let Some(referenced_properties) = dep.destructuring_properties() {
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

/// InnerGraph shares one UsedByExports per top-level symbol. Its uses tend to
/// be adjacent, so only keep the last set evaluated in this read-only scan.
#[derive(Default)]
struct ImportSpecifierConditions<'a> {
  last: Option<(&'a UsedByExports, ModuleIdentifier, bool)>,
}

fn import_specifier_dependency<'a>(
  connection: &ModuleGraphConnection,
  module_graph: &'a ModuleGraph,
) -> &'a ESMImportSpecifierDependency {
  module_graph
    .dependency_by_id(&connection.dependency_id)
    .downcast_ref::<ESMImportSpecifierDependency>()
    .expect("should be ESMImportSpecifierDependency")
}

/// Keep the runtime and the graph snapshot fixed for the lifetime of the scan.
pub(crate) fn import_specifier_conditions<'a>(
  runtime: Option<&'a RuntimeSpec>,
  module_graph: &'a ModuleGraph,
  exports_info_artifact: &'a ExportsInfoArtifact,
) -> impl FnMut(&ModuleGraphConnection, &DependencyCondition) -> Option<ConnectionState> + 'a {
  let mut conditions = ImportSpecifierConditions::default();
  let import_condition = &*ESM_IMPORT_SPECIFIER_DEPENDENCY_CONDITION;
  move |connection, condition| {
    // A branch guard wraps the import in a distinct condition.
    if !condition.ptr_eq(import_condition) {
      return None;
    }
    // FlagDependencyUsagePlugin runs before InlineExportsPlugin (stage 100).
    // Revisit this shortcut if usage analysis can run again after inlining.
    let dependency = import_specifier_dependency(connection, module_graph);
    Some(ConnectionState::Active(import_specifier_used_by_exports(
      dependency,
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
      Some(&mut conditions),
    )))
  }
}

fn import_specifier_state(
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ConnectionState {
  let dependency = import_specifier_dependency(connection, module_graph);
  let state = if connection_active_inline_value_for_esm_import_specifier(
    dependency,
    connection,
    runtime,
    module_graph,
    exports_info_artifact,
  ) {
    ConnectionState::Active(true)
  } else {
    inlined_import_state(
      connection,
      runtime,
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  };
  // Avoid scanning the export set for every read of an inactive inlined binding.
  if state.is_false() {
    return state;
  }
  // Only the source-side condition is shared. Inlining is per import.
  if import_specifier_used_by_exports(
    dependency,
    connection,
    runtime,
    module_graph,
    exports_info_artifact,
    None,
  ) {
    state
  } else {
    ConnectionState::Active(false)
  }
}

fn import_specifier_used_by_exports<'a>(
  dependency: &'a ESMImportSpecifierDependency,
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  conditions: Option<&mut ImportSpecifierConditions<'a>>,
) -> bool {
  let Some(usage) = dependency.used_by_exports.as_deref() else {
    return true;
  };
  if let Some(conditions) = conditions
    && !usage.has_deferred_pure_checks()
    && let UsedByExportsCondition::Set(names) = usage.condition()
  {
    let parent = *module_graph
      .get_parent_module(&connection.dependency_id)
      .expect("should have parent module");
    if let Some((prev, owner, active)) = conditions.last
      && std::ptr::eq(prev, usage)
      && owner == parent
    {
      return active;
    }
    let active = crate::parser_plugin::inner_graph::any_export_used(
      exports_info_artifact,
      &parent,
      runtime,
      names,
    );
    conditions.last = Some((usage, parent, active));
    return active;
  }
  connection_active_used_by_exports(
    connection,
    runtime,
    module_graph,
    exports_info_artifact,
    Some(usage),
  )
}

impl DependencyConditionFn for ESMImportSpecifierDependencyCondition {
  fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    import_specifier_state(
      connection,
      runtime,
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }
}
