use std::sync::LazyLock;

use itertools::Itertools;
use rspack_cacheable::{cacheable, cacheable_dyn, with::AsPreset};
use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  AsContextDependency, AwaitDependenciesInitFragment, BuildMetaDefaultObject, BuildMetaExportsType,
  ChunkGraph, ConditionalInitFragment, ConnectionState, DefaultInteropInitFragment, Dependency,
  DependencyCategory, DependencyCodeGeneration, DependencyCondition, DependencyConditionFn,
  DependencyDiagnosticsContext, DependencyId, DependencyLocation, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, EmittedImport, ExportProvided,
  ExportsInfoArtifact, ExportsType, ForwardId, ImportAttributes, ImportPhase, InitFragmentExt,
  InitFragmentKey, InitFragmentStage, LazyRole, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier, ModuleRef, ProvidedExports,
  ReferencedExport, ResourceIdentifier, RuntimeCondition, RuntimeSpec, RuntimeSpecRef,
  SideEffectsStateArtifact, SourceType, TemplateContext, TemplateReplaceSource,
  TypeReexportPresenceMode, filter_runtime, merge_runtime_condition_non_false,
};
use rspack_error::{Diagnostic, Error, Severity};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::{concat_string, sort::SortExt};

use crate::{Atom, JS_DEFAULT_KEYWORD, dependency::commonjs::OBJECT_PROTOTYPE_METHODS};

// ESMImportDependency is merged ESMImportSideEffectDependency.
#[cacheable]
#[derive(Debug)]
pub struct ESMImportSideEffectDependency {
  #[cacheable(with=AsPreset)]
  request: Atom,
  source_order: i32,
  id: DependencyId,
  range: DependencyRange,
  dependency_type: DependencyType,
  phase: ImportPhase,
  attributes: Option<ImportAttributes>,
  resource_identifier: ResourceIdentifier,
  loc: Option<DependencyLocation>,
  star_export: bool,
}

impl ESMImportSideEffectDependency {
  #[allow(clippy::too_many_arguments)]
  pub fn new(
    request: Atom,
    source_order: i32,
    range: DependencyRange,
    dependency_type: DependencyType,
    phase: ImportPhase,
    attributes: Option<ImportAttributes>,
    resource_identifier: ResourceIdentifier,
    loc: Option<DependencyLocation>,
    star_export: bool,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      source_order,
      request,
      range,
      dependency_type,
      phase,
      attributes,
      resource_identifier,
      loc,
      star_export,
    }
  }

  fn missing_module_active(&self, module_graph: &ModuleGraph) -> bool {
    !module_graph.is_lazy_dependency(&self.id)
  }
}

fn is_import_active(connection: Option<&ModuleGraphConnection>, ctxt: &TemplateContext) -> bool {
  let compilation = ctxt.compilation;
  connection.is_none_or(|con| {
    con.is_target_active(
      compilation.get_module_graph(),
      ctxt.runtime,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &compilation.exports_info_artifact,
    )
  })
}

pub fn esm_import_dependency_apply<T: ModuleDependency>(
  module_dependency: &T,
  source_order: i32,
  phase: ImportPhase,
  import_var: Option<&str>,
  code_generatable_context: &mut TemplateContext,
) {
  let compilation = code_generatable_context.compilation;
  let module_graph = compilation.get_module_graph();
  let connection = module_graph.connection_by_dependency_id(module_dependency.id());
  if !is_import_active(connection, code_generatable_context) {
    return;
  }

  let target_module =
    connection.and_then(|con| module_graph.module_by_identifier(con.module_identifier()));
  apply_active_esm_import(
    module_dependency,
    source_order,
    phase,
    import_var,
    connection,
    target_module,
    code_generatable_context,
  );
}

const ESM_IMPORT_PREFIX: &str = "ESM import ";

pub(super) fn last_import_evaluates_target(
  ctxt: &TemplateContext,
  source_order: i32,
  target: ModuleIdentifier,
) -> bool {
  ctxt.init_fragments.last().is_some_and(|previous| {
    previous.position() == source_order
      && previous.is_unconditional_esm_import()
      && matches!(previous.key(), InitFragmentKey::ESMImport(key)
        if key.strip_prefix(ESM_IMPORT_PREFIX) == Some(target.as_str()))
  })
}

/// Import specifiers already checked the connection while rendering the reference.
pub(super) fn apply_active_esm_import<T: ModuleDependency>(
  module_dependency: &T,
  source_order: i32,
  phase: ImportPhase,
  import_var: Option<&str>,
  connection: Option<&ModuleGraphConnection>,
  target_module: Option<&ModuleRef>,
  code_generatable_context: &mut TemplateContext,
) {
  let TemplateContext {
    compilation,
    emitted_imports,
    init_fragments,
    module,
    runtime,
    runtime_template,
    ..
  } = code_generatable_context;
  let module_graph = compilation.get_module_graph();
  let module_graph_cache = &compilation.module_graph_cache_artifact;
  let weak = module_dependency.weak() || module_graph.is_lazy_dependency(module_dependency.id());
  if weak {
    // lazy
    if target_module.is_none() {
      return;
    }
    // weak
    if let Some(target_module) = target_module
      && ChunkGraph::get_module_id(&compilation.module_ids_artifact, target_module.identifier())
        .is_none()
    {
      return;
    }
  }

  let runtime_condition = if weak {
    RuntimeCondition::Boolean(false)
  } else if let Some(connection) = connection
    && runtime.is_some_and(|runtime| runtime.len() != 1)
  {
    filter_runtime(*runtime, |r| {
      connection.is_target_active(
        module_graph,
        r,
        module_graph_cache,
        &compilation
          .build_module_graph_artifact
          .side_effects_state_artifact,
        &compilation.exports_info_artifact,
      )
    })
  } else {
    // For a single or unspecified runtime, the target already passed the same check.
    RuntimeCondition::Boolean(true)
  };

  let generated;
  let import_var = match import_var {
    Some(name) => name,
    None => {
      generated = compilation.get_import_var(
        module.identifier(),
        target_module,
        module_dependency.user_request(),
        phase,
        *runtime,
      );
      &generated
    }
  };
  let (import_content, default_interop) = runtime_template.import_statement(
    *module,
    compilation,
    target_module,
    import_var,
    module_dependency.request(),
    phase,
    false,
  );
  // https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/dependencies/HarmonyImportDependency.js#L282-L285
  let module_key = target_module.map_or(module_dependency.request(), |m| m.identifier().as_str());
  let prefix = if phase.is_defer() {
    "deferred ESM import "
  } else {
    ESM_IMPORT_PREFIX
  };
  let key = concat_string!(prefix, module_key);

  if let Some(imports) = emitted_imports
    && let Some(target) = target_module
    && !matches!(runtime_condition, RuntimeCondition::Boolean(false))
  {
    let bindings = imports.entry(target.identifier()).or_default();
    if let Some(binding) = bindings
      .iter_mut()
      .find(|binding| binding.import_var == import_var)
    {
      binding.runtime_condition =
        merge_runtime_condition_non_false(&binding.runtime_condition, &runtime_condition, *runtime);
    } else {
      bindings.push(EmittedImport {
        import_var: import_var.to_string(),
        phase: if phase.is_defer() && target.build_meta().has_top_level_await() {
          ImportPhase::Evaluation
        } else {
          phase
        },
        runtime_condition: runtime_condition.clone(),
      });
    }
  }

  let interop_condition = default_interop.then(|| runtime_condition.clone());
  let is_async_module = matches!(target_module, Some(target_module) if ModuleGraph::is_async(&compilation.async_modules_artifact, &target_module.identifier()));
  init_fragments.push(Box::new(ConditionalInitFragment::new(
    import_content,
    InitFragmentStage::StageESMImports,
    source_order,
    InitFragmentKey::ESMImport(key),
    None,
    runtime_condition,
  )));
  if is_async_module {
    init_fragments.push(AwaitDependenciesInitFragment::new_single(import_var.to_string()).boxed());
  }
  if let Some(runtime_condition) = interop_condition {
    init_fragments.push(
      DefaultInteropInitFragment::new(
        import_var.to_owned(),
        if is_async_module {
          InitFragmentStage::StageAsyncESMImports
        } else {
          InitFragmentStage::StageESMImports
        },
        source_order,
        runtime_condition,
      )
      .boxed(),
    );
  }
}

/// Lists up to ten exports in full. For longer lists, shows four names around the
/// missing name's insertion point in alphabetical order and counts the rest.
fn format_possible_exports(exports: &[Atom], missing: &Atom) -> String {
  const FULL_LIST_LIMIT: usize = 10;
  const WINDOW_SIZE: usize = 4;

  if exports.len() <= FULL_LIST_LIMIT {
    return exports.iter().join(", ");
  }

  let pos = exports.partition_point(|name| name < missing);
  let omitted = exports.len() - WINDOW_SIZE;
  let start = pos.saturating_sub(WINDOW_SIZE / 2).min(omitted);
  let nearby = &exports[start..start + WINDOW_SIZE];
  format!("{}, and {omitted} more", nearby.iter().format(", "))
}

#[allow(clippy::too_many_arguments)]
pub fn esm_import_dependency_get_linking_error<T: ModuleDependency>(
  module_dependency: &T,
  parent_module: &ModuleRef,
  ids: &[Atom],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  name: &Atom,
  is_reexport: bool,
  should_error: bool,
  diagnostics_context: &DependencyDiagnosticsContext,
) -> Option<Diagnostic> {
  let imported_module = module_graph.get_module_by_dependency_id(module_dependency.id())?;
  if imported_module.first_error().is_some() {
    return None;
  }
  // CommonJS wrappers like `react/jsx-runtime` only report named imports known to be missing.
  // Fast path: skips `get_exports_type` so JSX imports don't contend on the same DashMap shard.
  let imported_meta = imported_module.build_meta();
  if matches!(
    (imported_meta.exports_type(), imported_meta.default_object()),
    (
      BuildMetaExportsType::Dynamic,
      BuildMetaDefaultObject::Redirect
    )
  ) && ids.first().is_some_and(|id| id != "default")
    && !matches!(
      exports_info_artifact
        .get_exports_info_data(&imported_module.identifier())
        .is_export_provided(exports_info_artifact, ids),
      Some(ExportProvided::NotProvided)
    )
  {
    return None;
  }
  let exports_type = imported_module.get_exports_type(
    module_graph,
    module_graph_cache,
    exports_info_artifact,
    parent_module.build_meta().strict_esm_module(),
  );
  let additional_msg = || {
    if is_reexport {
      format!("(reexported as '{name}')")
    } else {
      format!("(imported as '{name}')")
    }
  };
  let create_error = |message: String| {
    let (severity, title) = if should_error {
      (Severity::Error, "ESModulesLinkingError")
    } else {
      (Severity::Warning, "ESModulesLinkingWarning")
    };
    let mut error = if let Some(span) = module_dependency.range()
      && let Some(source) = diagnostics_context.module_source(parent_module.as_ref())
    {
      Error::from_shared_source(
        Some(source),
        span.start as usize,
        span.end as usize,
        title.to_string(),
        message,
      )
    } else {
      let mut error = rspack_error::error!(message);
      error.code = Some(title.into());
      error
    };
    error.severity = severity;
    error.hide_stack = Some(true);
    let mut diagnostic = Diagnostic::from(error);
    diagnostic.module_identifier = Some(parent_module.identifier());
    diagnostic
  };
  if matches!(
    exports_type,
    ExportsType::Namespace | ExportsType::DefaultWithNamed
  ) {
    if ids.is_empty() {
      return None;
    }
    let imported_module_identifier = imported_module.identifier();
    let exports_info = exports_info_artifact.get_exports_info_data(&imported_module_identifier);
    if (!matches!(exports_type, ExportsType::DefaultWithNamed) || ids[0] != "default")
      && matches!(
        exports_info.is_export_provided(exports_info_artifact, ids),
        Some(ExportProvided::NotProvided)
      )
    {
      // For type re-export cases:
      //   1. export { T } from "./types";
      //   2. import { T } from "./types"; export { T };
      // Check if the export is really a type export, if it is, then skip the error.
      let type_reexports_presence = parent_module.build_info().type_reexports_presence;
      // ref: https://github.com/evanw/esbuild/blob/f4159a7b823cd5fe2217da2c30e8873d2f319667/internal/linker/linker.go#L3129-L3131
      if !matches!(
        type_reexports_presence,
        TypeReexportPresenceMode::NoTolerant
      ) && parent_module
        .build_info()
        .collected_typescript_info
        .is_some()
        && ids.len() == 1
        && matches!(
          exports_info_artifact
            .get_exports_info_data(&parent_module.identifier())
            .is_export_provided(exports_info_artifact, std::slice::from_ref(name)),
          Some(ExportProvided::Provided)
        )
      {
        if matches!(
          type_reexports_presence,
          TypeReexportPresenceMode::TolerantNoCheck
        ) {
          return None;
        }
        if find_type_exports_from_outgoings(
          module_graph,
          &imported_module_identifier,
          &ids[0],
          &mut IdentifierSet::default(),
        ) {
          return None;
        }
      }
      let mut rest = ids;
      let mut is_fake_namespace = false;
      let mut maybe_exports_info =
        Some(exports_info_artifact.get_exports_info_data(&imported_module_identifier));
      while let Some((id, tail)) = rest.split_first()
        && let Some(exports_info) = &maybe_exports_info
      {
        rest = tail;
        if is_fake_namespace && id == "default" {
          is_fake_namespace = false;
          continue;
        }
        let export_info = exports_info.get_read_only_export_info(id);
        if matches!(export_info.provided(), Some(ExportProvided::NotProvided)) {
          let mut provided_exports = exports_info.get_provided_exports();
          // An enum provides every `Object.prototype` member, which are not useful suggestions.
          if let ProvidedExports::ProvidedNames(names) = &mut provided_exports
            && OBJECT_PROTOTYPE_METHODS
              .iter()
              .all(|method| names.iter().any(|name| name == method))
          {
            names.retain(|name| !OBJECT_PROTOTYPE_METHODS.contains(&name.as_str()));
          }
          if is_fake_namespace
            && let ProvidedExports::ProvidedNames(names) = &mut provided_exports
            && !names.iter().any(|name| name == "default")
          {
            names.push(JS_DEFAULT_KEYWORD.clone());
            names.sort_introsort();
          }
          let more_info = if let ProvidedExports::ProvidedNames(exports) = &provided_exports {
            if exports.is_empty() {
              " (module has no exports)".to_string()
            } else {
              format!(
                " (possible exports: {})",
                format_possible_exports(exports, id)
              )
            }
          } else {
            " (possible exports unknown)".to_string()
          };
          let msg = format!(
            "export {} {} was not found in '{}'{more_info}",
            ids[..ids.len() - tail.len()]
              .iter()
              .map(|id| format!("'{id}'"))
              .collect::<Vec<_>>()
              .join("."),
            additional_msg(),
            module_dependency.user_request(),
          );
          return Some(create_error(msg));
        }
        let Some(nested_exports_info) = export_info.exports_info() else {
          maybe_exports_info = None;
          continue;
        };
        is_fake_namespace = export_info.default_points_to_self();
        maybe_exports_info = Some(nested_exports_info.as_data(exports_info_artifact));
      }
      let msg = format!(
        "export {} {} was not found in '{}'",
        ids
          .iter()
          .map(|id| format!("'{id}'"))
          .collect::<Vec<_>>()
          .join("."),
        additional_msg(),
        module_dependency.user_request()
      );
      return Some(create_error(msg));
    }
  }
  #[allow(clippy::collapsible_match)]
  match exports_type {
    ExportsType::DefaultOnly => {
      if !ids.is_empty() && ids[0] != "default" {
        let msg = format!(
          "Can't import the named export {} {} from default-exporting module (only default export is available)",
          ids
            .iter()
            .map(|id| format!("'{id}'"))
            .collect::<Vec<_>>()
            .join("."),
          additional_msg(),
        );
        return Some(create_error(msg));
      }
    }
    ExportsType::DefaultWithNamed => {
      if !ids.is_empty()
        && ids[0] != "default"
        && matches!(
          imported_module.build_meta().default_object(),
          BuildMetaDefaultObject::RedirectWarn
        )
        // Ignore the JSON named exports warning: this doesn't follow the standards
        // but it's widely used by the community, other bundlers also ignore the warning.
        && imported_module.build_info().json_data.is_none()
      {
        let msg = format!(
          "Should not import the named export {} {} from default-exporting module (only default export is available soon)",
          ids
            .iter()
            .map(|id| format!("'{id}'"))
            .collect::<Vec<_>>()
            .join("."),
          additional_msg(),
        );
        return Some(create_error(msg));
      }
    }
    _ => {}
  }
  None
}

fn find_type_exports_from_outgoings(
  mg: &ModuleGraph,
  module_identifier: &ModuleIdentifier,
  export_name: &Atom,
  visited: &mut IdentifierSet,
) -> bool {
  visited.insert(*module_identifier);
  let module = mg
    .module_by_identifier(module_identifier)
    .expect("should have module");
  // bailout the check of this export chain if there is a module that not transpiled from
  // typescript, we only support that the export chain is all transpiled typescript, if not
  // the check will be very slow especially when big javascript npm package exists.
  let Some(info) = &module.build_info().collected_typescript_info else {
    return false;
  };
  if info.type_exports.contains(export_name) {
    return true;
  }
  for connection in mg.get_outgoing_connections(module_identifier) {
    if visited.contains(connection.module_identifier()) {
      continue;
    }
    let dependency = mg.dependency_by_id(&connection.dependency_id);
    if !matches!(
      dependency.dependency_type(),
      DependencyType::EsmImport | DependencyType::EsmExportImport
    ) {
      continue;
    }
    if find_type_exports_from_outgoings(mg, connection.module_identifier(), export_name, visited) {
      return true;
    }
  }
  false
}

#[cacheable_dyn]
impl Dependency for ESMImportSideEffectDependency {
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

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &self.dependency_type
  }

  fn get_phase(&self) -> ImportPhase {
    self.phase
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    self.attributes.as_ref()
  }

  fn get_module_evaluation_side_effects_state(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    module_chain: &mut SsoHashSet<ModuleIdentifier>,
    connection_state_cache: &mut IdentifierMap<ConnectionState>,
  ) -> ConnectionState {
    if let Some(module) = module_graph.get_module_by_dependency_id(&self.id) {
      module.get_side_effects_connection_state(
        module_graph,
        module_graph_cache,
        side_effects_state_artifact,
        module_chain,
        connection_state_cache,
      )
    } else {
      ConnectionState::Active(self.missing_module_active(module_graph))
    }
  }

  fn resource_identifier(&self) -> Option<&str> {
    Some(&self.resource_identifier)
  }

  fn get_referenced_exports(
    &self,
    _module_graph: &ModuleGraph,
    _module_graph_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<RuntimeSpecRef<'_>>,
  ) -> Vec<ReferencedExport> {
    vec![]
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }

  fn forward_id(&self) -> ForwardId {
    ForwardId::Empty
  }

  fn lazy_role(&self) -> Option<LazyRole> {
    (self.dependency_type == DependencyType::EsmExportImport).then_some(if self.star_export {
      LazyRole::StarReexportSideEffect
    } else {
      LazyRole::ReexportSideEffect
    })
  }
}

#[cacheable_dyn]
impl ModuleDependency for ESMImportSideEffectDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    Some(ESM_IMPORT_SIDE_EFFECT_DEPENDENCY_CONDITION.clone())
  }
}

impl AsContextDependency for ESMImportSideEffectDependency {}

struct ESMImportSideEffectDependencyCondition;

static ESM_IMPORT_SIDE_EFFECT_DEPENDENCY_CONDITION: LazyLock<DependencyCondition> =
  LazyLock::new(|| DependencyCondition::new(ESMImportSideEffectDependencyCondition));

pub(super) fn inlined_import_state(
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ConnectionState {
  // Direct imports already evaluate the target via ESMImportSideEffectDependency.
  // After SideEffectsFlagPlugin skips a barrel, only the specifier points at the target.
  if module_graph
    .get_dep_meta_if_existing(&connection.dependency_id)
    .is_none()
  {
    return ConnectionState::Active(false);
  }
  ESMImportSideEffectDependencyCondition.get_connection_state(
    connection,
    runtime,
    module_graph,
    module_graph_cache,
    side_effects_state_artifact,
    exports_info_artifact,
  )
}

impl DependencyConditionFn for ESMImportSideEffectDependencyCondition {
  fn get_connection_state(
    &self,
    conn: &rspack_core::ModuleGraphConnection,
    _runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let id = *conn.module_identifier();
    if let Some(state) = side_effects_state_artifact.module_evaluation_side_effects_state(&id) {
      return state;
    }
    if let Some(module) = module_graph.module_by_identifier(&id) {
      module.get_side_effects_connection_state(
        module_graph,
        module_graph_cache,
        side_effects_state_artifact,
        &mut SsoHashSet::default(),
        &mut IdentifierMap::default(),
      )
    } else {
      ConnectionState::Active(!module_graph.is_lazy_dependency(&conn.dependency_id))
    }
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMImportSideEffectDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &rspack_core::Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    // A deferred target emits nothing; a missing target emits an error.
    compilation
      .get_module_graph()
      .is_lazy_dependency(&self.id)
      .hash(hasher);
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMImportSideEffectDependencyTemplate::template_type())
  }
}

#[derive(Debug, Clone, Default)]
pub struct ESMImportSideEffectDependencyTemplate;

impl ESMImportSideEffectDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::EsmImport)
  }
}

impl DependencyTemplate for ESMImportSideEffectDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    _source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMImportSideEffectDependency>()
      .expect("ESMImportSideEffectDependencyTemplate should only be used for ESMImportSideEffectDependency");
    let TemplateContext {
      compilation,
      concatenation_scope,
      ..
    } = code_generatable_context;
    let module_graph = compilation.get_module_graph();

    let connection = module_graph.connection_by_dependency_id(&dep.id);
    let module =
      connection.and_then(|con| module_graph.module_by_identifier(con.module_identifier()));

    if module.is_none() && !dep.missing_module_active(module_graph) {
      return;
    }

    if let Some(module) = module {
      let source_types = module.source_types(module_graph);
      if source_types
        .iter()
        .all(|source_type| matches!(source_type, SourceType::Css))
      {
        return;
      }
    }

    if let Some(scope) = concatenation_scope
      && module.is_some_and(|m| scope.is_module_in_scope(&m.identifier()))
    {
      return;
    }
    if is_import_active(connection, code_generatable_context) {
      apply_active_esm_import(
        dep,
        dep.source_order,
        dep.phase,
        None,
        connection,
        module,
        code_generatable_context,
      );
    }
  }
}
