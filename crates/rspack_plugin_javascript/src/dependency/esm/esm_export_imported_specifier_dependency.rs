use std::{
  cell::OnceCell,
  hash::BuildHasherDefault,
  sync::{Arc, LazyLock},
};

use indexmap::IndexMap;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsOption, AsPreset},
};
use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  AsContextDependency, ChunkGraph, ConditionalInitFragment, ConnectionState, Dependency,
  DependencyCategory, DependencyCodeGeneration, DependencyCondition, DependencyConditionFn,
  DependencyDiagnosticsContext, DependencyId, DependencyLocation, DependencyRange,
  DependencyTemplate, DependencyTemplateType, DependencyType, DetermineExportAssignments,
  DetermineExportAssignmentsValue, ESMExportBinding, ESMExportInitFragment, ExportInfoData,
  ExportMode, ExportModeDynamicReexport, ExportModeEmptyStar, ExportModeFakeNamespaceObject,
  ExportModeNormalReexport, ExportModeReexportDynamicDefault, ExportModeReexportNamedDefault,
  ExportModeReexportNamespaceObject, ExportModeReexportUndefined, ExportNameOrSpec,
  ExportPresenceMode, ExportProvided, ExportSpec, ExportsInfoArtifact, ExportsInfoData,
  ExportsOfExportsSpec, ExportsSpec, ExportsType, ForwardId, GetTargetResult, ImportAttributes,
  ImportPhase, InitFragmentExt, InitFragmentKey, InitFragmentStage, JavascriptParserOptions,
  LazyRole, ModuleCodeTemplate, ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, NormalInitFragment, NormalReexportItem, ReferencedExport, ResourceIdentifier,
  RuntimeCondition, RuntimeGlobals, RuntimeSpec, RuntimeSpecRef, SideEffectsStateArtifact,
  StarReexportsInfo, TemplateContext, TemplateReplaceSource, UsageState, UsedName,
  collect_referenced_export_items, create_exports_object_referenced, create_no_exports_referenced,
  filter_runtime, get_target, get_terminal_binding, property_access,
  render_make_deferred_namespace_mode_from_exports_type, to_normal_comment,
};
use rspack_error::{Diagnostic, Error, Severity};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::IndexAtomSet;
use rspack_util::{concat_string, json_stringify};
use rustc_hash::{FxHashSet as HashSet, FxHasher};

use super::{
  esm_import_dependency::{esm_import_dependency_get_linking_error, inlined_import_state},
  esm_import_dependency_apply,
  esm_import_specifier_dependency::ImportIds,
};
use crate::{
  Atom, JS_DEFAULT_KEYWORD, connection_active_inline_value_for_esm_export_imported_specifier,
  visitors::AtomMembers,
};

const DYNAMIC_REEXPORT_RUNTIME_THRESHOLD: usize = 16;
const DYNAMIC_REEXPORT_INLINE_COMPARISON_THRESHOLD: usize = 3;

pub(crate) type StarExportAssignments = DetermineExportAssignmentsValue;

// Create __rspack_context.d(__rspack_exports, {}).
// case1: `import { a } from 'a'; export { a }`
// case2: `export { a } from 'a';`
// case3: `export * from 'a'`
#[cacheable]
#[derive(Debug)]
pub struct ESMExportImportedSpecifierDependency {
  pub id: DependencyId,
  ids: ImportIds,
  #[cacheable(with=AsOption<AsPreset>)]
  pub name: Option<Atom>,
  #[cacheable(with=AsPreset)]
  pub request: Atom,
  source_order: i32,
  /// Position in the parent module's `BuildInfo::all_star_exports` for `export *`.
  pub star_export_index: Option<usize>,
  range: DependencyRange,
  phase: ImportPhase,
  attributes: Option<ImportAttributes>,
  resource_identifier: ResourceIdentifier,
  export_presence_mode: ExportPresenceMode,
  loc: Option<DependencyLocation>,
}

impl ESMExportImportedSpecifierDependency {
  #[allow(clippy::too_many_arguments)]
  pub fn new(
    request: Atom,
    source_order: i32,
    ids: AtomMembers,
    name: Option<Atom>,
    star_export_index: Option<usize>,
    range: DependencyRange,
    export_presence_mode: ExportPresenceMode,
    phase: ImportPhase,
    attributes: Option<ImportAttributes>,
    resource_identifier: ResourceIdentifier,
    loc: Option<DependencyLocation>,
  ) -> Self {
    Self {
      id: DependencyId::new(),
      source_order,
      name,
      request,
      ids: ImportIds::new(ids),
      resource_identifier,
      star_export_index,
      range,
      export_presence_mode,
      phase,
      attributes,
      loc,
    }
  }

  // Because it is shared by multiply ESMExportImportedSpecifierDependency, so put it to `BuildInfo`
  pub fn active_exports<'a>(&self, module_graph: &'a ModuleGraph) -> &'a HashSet<Atom> {
    &module_graph
      .get_parent_module(&self.id)
      .and_then(|ident| module_graph.module_by_identifier(ident))
      .expect("should have mgm")
      .build_info()
      .esm_named_exports
  }

  // Because it is shared by multiply ESMExportImportedSpecifierDependency, so put it to `BuildInfo`
  pub fn all_star_exports<'a>(
    &self,
    module_graph: &'a ModuleGraph,
  ) -> Option<(ModuleIdentifier, &'a [DependencyId])> {
    let module = module_graph
      .get_parent_module(&self.id)
      .and_then(|ident| module_graph.module_by_identifier(ident))?;
    Some((module.identifier(), &module.build_info().all_star_exports))
  }

  pub fn get_ids<'a>(&'a self, mg: &'a ModuleGraph) -> &'a [Atom] {
    mg.get_dep_meta_if_existing(&self.id)
      .map_or(self.ids.as_slice(), |meta| meta.ids.as_slice())
  }

  pub fn get_mode(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ExportMode {
    let key = (self.id, runtime.map(|r| r.bits().clone()));
    module_graph_cache.cached_get_mode(key, || {
      self.get_mode_inner(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        runtime,
        None,
      )
    })
  }

  fn get_mode_inner(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    shared_star_assignments: Option<&OnceCell<StarExportAssignments>>,
  ) -> ExportMode {
    let id = &self.id;
    let Some(imported_module_identifier) = module_graph.module_identifier_by_dependency_id(id)
    else {
      // if it's not exists in module graph and has the lazy mark, then it's never picked up to make the module
      return if module_graph.is_lazy_dependency(&self.id) {
        ExportMode::LazyMake
      } else {
        ExportMode::Missing
      };
    };

    let parent_module = module_graph
      .get_parent_module(id)
      .expect("should have parent module");

    if let Some(name) = &self.name {
      let exports_info = exports_info_artifact.get_exports_info_data(parent_module);
      let export_info = exports_info.get_read_only_export_info(name);
      if !export_info.is_used(runtime) {
        return ExportMode::Unused;
      }

      let name = name.clone();
      let strict = module_graph
        .module_by_identifier(parent_module)
        .expect("should have mgm")
        .get_strict_esm_module();
      let imported_exports_type = module_graph
        .module_by_identifier(imported_module_identifier)
        .expect("should have module")
        .get_exports_type(
          module_graph,
          module_graph_cache,
          exports_info_artifact,
          strict,
        );
      let mut ids = self.get_ids(module_graph);
      let is_default = ids.first().is_some_and(|id| id == "default");

      if is_default {
        match imported_exports_type {
          ExportsType::Dynamic => {
            return ExportMode::ReexportDynamicDefault(ExportModeReexportDynamicDefault { name });
          }
          ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
            if ids.len() == 1 {
              return ExportMode::ReexportNamedDefault(ExportModeReexportNamedDefault {
                partial_namespace_export_info: export_info.id(),
                name,
              });
            }
            // A redirected require("./data.json").key reads a property of the
            // default value. Forward the remaining path as a normal re-export.
            ids = &ids[1..];
          }
          _ => {}
        }
      }

      // reexporting with a fixed name
      let export_info = export_info.id();
      let res = if ids.is_empty() {
        // export * as name
        match imported_exports_type {
          ExportsType::DefaultOnly => {
            ExportMode::ReexportFakeNamespaceObject(ExportModeFakeNamespaceObject {
              name,
              partial_namespace_export_info: export_info,
              fake_type: 0,
            })
          }
          ExportsType::DefaultWithNamed => {
            ExportMode::ReexportFakeNamespaceObject(ExportModeFakeNamespaceObject {
              name,
              partial_namespace_export_info: export_info,
              fake_type: 2,
            })
          }
          _ => ExportMode::ReexportNamespaceObject(ExportModeReexportNamespaceObject {
            name,
            partial_namespace_export_info: export_info,
          }),
        }
      } else {
        // export { name as name }
        match imported_exports_type {
          ExportsType::DefaultOnly if !is_default => {
            ExportMode::ReexportUndefined(ExportModeReexportUndefined { name })
          }
          _ => ExportMode::NormalReexport(ExportModeNormalReexport {
            items: vec![NormalReexportItem {
              name,
              ids: ids.to_vec(),
              hidden: false,
              checked: false,
              export_info,
            }],
          }),
        }
      };
      return res;
    }

    let exports_info = exports_info_artifact.get_exports_info_data(parent_module);
    if !exports_info.is_used(runtime) {
      return ExportMode::Unused;
    }

    // export * from
    let StarReexportsInfo {
      exports,
      checked,
      dynamic_ignored_exports,
      hidden,
    } = self.get_star_reexports_with_assignments(
      module_graph,
      exports_info_artifact,
      runtime,
      exports_info,
      imported_module_identifier,
      self.get_previous_star_exports(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        shared_star_assignments,
      ),
    );

    let Some(exports) = exports else {
      return ExportMode::DynamicReexport(Box::new(ExportModeDynamicReexport {
        ignored: dynamic_ignored_exports,
        hidden,
      }));
    };

    if exports.is_empty() {
      return ExportMode::EmptyStar(ExportModeEmptyStar { hidden });
    }

    let mut items = exports
      .iter()
      .map(|export_name| NormalReexportItem {
        name: export_name.clone(),
        ids: vec![export_name.clone()],
        hidden: false,
        checked: checked
          .as_ref()
          .map(|c| c.contains(export_name))
          .unwrap_or_default(),
        export_info: exports_info.get_read_only_export_info(export_name).id(),
      })
      .collect::<Vec<_>>();

    if let Some(hidden) = &hidden {
      for export_name in hidden.iter() {
        items.push(NormalReexportItem {
          name: export_name.clone(),
          ids: vec![export_name.clone()],
          hidden: true,
          checked: false,
          export_info: exports_info.get_read_only_export_info(export_name).id(),
        });
      }
    }

    ExportMode::NormalReexport(ExportModeNormalReexport { items })
  }

  pub fn get_star_reexports(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    exports_info: &ExportsInfoData,
    imported_module_identifier: &ModuleIdentifier,
  ) -> StarReexportsInfo {
    self.get_star_reexports_with_assignments(
      module_graph,
      exports_info_artifact,
      runtime,
      exports_info,
      imported_module_identifier,
      self.get_previous_star_exports(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        None,
      ),
    )
  }

  fn get_star_reexports_with_assignments(
    &self,
    module_graph: &ModuleGraph,
    exports_info_artifact: &ExportsInfoArtifact,
    runtime: Option<&RuntimeSpec>,
    exports_info: &ExportsInfoData,
    imported_module_identifier: &ModuleIdentifier,
    previous: Option<PreviousStarExports<'_>>,
  ) -> StarReexportsInfo {
    let imported_exports_info =
      exports_info_artifact.get_exports_info_data(imported_module_identifier);

    let no_extra_exports = matches!(
      imported_exports_info.other_exports_info().provided(),
      Some(ExportProvided::NotProvided)
    );
    let no_extra_imports = matches!(
      exports_info.other_exports_info().get_used(runtime),
      UsageState::Unused
    );

    let active_exports = self.active_exports(module_graph);
    let is_hidden = |name: &Atom, info: &ExportInfoData| {
      previous.as_ref().is_some_and(|stars| {
        stars.is_hidden(
          name,
          matches!(info.provided(), Some(ExportProvided::Provided)),
        )
      })
    };

    if !no_extra_exports && !no_extra_imports {
      let mut ignored_exports = active_exports.clone();
      ignored_exports.insert(JS_DEFAULT_KEYWORD.clone());
      let hidden_exports = previous.as_ref().map(|stars| {
        stars
          .assignments
          .names
          .iter()
          .take(stars.names_len)
          .filter(|name| !ignored_exports.contains(*name) && stars.is_hidden(name, false))
          .cloned()
          .collect::<HashSet<_>>()
      });
      return StarReexportsInfo {
        dynamic_ignored_exports: ignored_exports,
        hidden: hidden_exports,
        ..Default::default()
      };
    }

    let is_ignored = |name: &Atom| name == &*JS_DEFAULT_KEYWORD || active_exports.contains(name);
    let mut exports = HashSet::default();
    let mut checked = HashSet::default();
    let mut hidden = previous.as_ref().map(|_| HashSet::default());

    // When both sides are known, scan the smaller set. A wide barrel can have
    // thousands of names while each star contributes just one.
    if no_extra_imports
      && (!no_extra_exports
        || exports_info.exports().len() <= imported_exports_info.exports().len())
    {
      for export_info in exports_info.exports().values() {
        let export_name = export_info.name().expect("should have export name");
        if is_ignored(export_name) || !export_info.is_used(runtime) {
          continue;
        }

        let imported_export_info = imported_exports_info.get_read_only_export_info(export_name);
        if matches!(
          imported_export_info.provided(),
          Some(ExportProvided::NotProvided)
        ) {
          continue;
        }

        if let Some(hidden) = hidden.as_mut()
          && is_hidden(export_name, imported_export_info)
        {
          hidden.insert(export_name.clone());
          continue;
        }

        exports.insert(export_name.clone());
        if matches!(
          imported_export_info.provided(),
          Some(ExportProvided::Provided)
        ) {
          continue;
        }
        checked.insert(export_name.clone());
      }
    } else {
      debug_assert!(no_extra_exports);
      for imported_export_info in imported_exports_info.exports().values() {
        let imported_export_info_name = imported_export_info
          .name()
          .expect("should have export name");
        if is_ignored(imported_export_info_name)
          || matches!(
            imported_export_info.provided(),
            Some(ExportProvided::NotProvided)
          )
        {
          continue;
        }
        if !exports_info
          .get_read_only_export_info(imported_export_info_name)
          .is_used(runtime)
        {
          continue;
        }
        if let Some(hidden) = hidden.as_mut()
          && is_hidden(imported_export_info_name, imported_export_info)
        {
          hidden.insert(imported_export_info_name.clone());
          continue;
        }

        exports.insert(imported_export_info_name.clone());
        if matches!(
          imported_export_info.provided(),
          Some(ExportProvided::Provided)
        ) {
          continue;
        }
        checked.insert(imported_export_info_name.clone());
      }
    }

    StarReexportsInfo {
      dynamic_ignored_exports: HashSet::default(),
      exports: Some(exports),
      checked: Some(checked),
      hidden,
    }
  }

  fn get_previous_star_exports<'a>(
    &self,
    module_graph: &'a ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    shared_star_assignments: Option<&OnceCell<StarExportAssignments>>,
  ) -> Option<PreviousStarExports<'a>> {
    let index = self.star_export_index?;
    let (parent, dependencies) = self.all_star_exports(module_graph)?;
    if dependencies.len() < 2 {
      return None;
    }
    debug_assert_eq!(dependencies[index], self.id);
    let compute =
      || determine_export_assignments(module_graph, exports_info_artifact, parent, dependencies);
    let assignments = match shared_star_assignments {
      Some(assignments) => assignments.get_or_init(compute).clone(),
      None => module_graph_cache.cached_determine_export_assignments(parent, compute),
    };
    Some(PreviousStarExports {
      names_len: assignments.boundaries[..index].last().copied().unwrap_or(0),
      assignments,
      dependencies: &dependencies[..index],
    })
  }

  pub fn add_export_fragments(&self, ctxt: &mut TemplateContext, mode: ExportMode) {
    let module = ctxt.module;
    let runtime = ctxt.runtime;
    let compilation = ctxt.compilation;
    let mg = &compilation.get_module_graph();
    let mg_cache = &compilation.module_graph_cache_artifact;
    let exports_info_artifact = &compilation.exports_info_artifact;
    let module_identifier = module.identifier();
    let target_module = mg.get_module_by_dependency_id(&self.id);
    let import_var = compilation.get_import_var(
      module_identifier,
      target_module,
      self.user_request(),
      self.phase,
      runtime,
    );
    esm_import_dependency_apply(self, self.source_order, self.phase, Some(&import_var), ctxt);
    match mode {
      ExportMode::Missing | ExportMode::LazyMake | ExportMode::EmptyStar(_) => {
        ctxt.init_fragments.push(
          NormalInitFragment::new(
            "/* empty/unused ESM star reexport */\n".to_string(),
            InitFragmentStage::StageESMExports,
            1,
            InitFragmentKey::ESMEmptyReexport(import_var.to_string()),
            None,
          )
          .boxed(),
        );
      }
      ExportMode::Unused => ctxt.init_fragments.push(
        NormalInitFragment::new(
          to_normal_comment("unused reexport *"),
          InitFragmentStage::StageESMExports,
          1,
          InitFragmentKey::ESMUnusedReexport(import_var.to_string()),
          None,
        )
        .boxed(),
      ),
      ExportMode::ReexportDynamicDefault(ExportModeReexportDynamicDefault { name }) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let key = render_used_name(exports_info, runtime, &name);

        let init_fragment = self
          .get_reexport_fragment(
            ctxt,
            "reexport default from dynamic",
            key,
            &import_var,
            ValueKey::Null,
          )
          .boxed();
        ctxt.init_fragments.push(init_fragment);
      }
      ExportMode::ReexportNamedDefault(mode) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let key = render_used_name(exports_info, runtime, &mode.name);
        let init_fragment = self
          .get_reexport_fragment(
            ctxt,
            "reexport default export from named module",
            key,
            &import_var,
            ValueKey::Name,
          )
          .boxed();
        ctxt.init_fragments.push(init_fragment);
      }
      ExportMode::ReexportNamespaceObject(mode) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let key = render_used_name(exports_info, runtime, &mode.name);

        if self.phase.is_defer()
          && let Some(target_module) = target_module
          && !target_module.build_meta().has_top_level_await()
        {
          let exports_type = target_module.get_exports_type(
            mg,
            mg_cache,
            exports_info_artifact,
            module.get_strict_esm_module(),
          );
          let (namespace_cache, namespace_expr) = self
            .get_reexport_deferred_namespace_object_fragments(
              ctxt,
              key,
              &import_var,
              target_module.identifier(),
              exports_type,
            );
          ctxt.init_fragments.push(namespace_cache.boxed());
          ctxt.init_fragments.push(namespace_expr.boxed());
          return;
        }

        let init_fragment = self
          .get_reexport_fragment(
            ctxt,
            "reexport module object",
            key,
            &import_var,
            ValueKey::Name,
          )
          .boxed();
        ctxt.init_fragments.push(init_fragment);
      }
      ExportMode::ReexportFakeNamespaceObject(mode) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let key = render_used_name(exports_info, runtime, &mode.name);

        if self.phase.is_defer()
          && let Some(target_module) = target_module
          && !target_module.build_meta().has_top_level_await()
        {
          let exports_type = target_module.get_exports_type(
            mg,
            mg_cache,
            exports_info_artifact,
            module.get_strict_esm_module(),
          );
          let (namespace_cache, namespace_expr) = self
            .get_reexport_deferred_namespace_object_fragments(
              ctxt,
              key,
              &import_var,
              target_module.identifier(),
              exports_type,
            );
          ctxt.init_fragments.push(namespace_cache.boxed());
          ctxt.init_fragments.push(namespace_expr.boxed());
          return;
        }

        let (namespace_cache, namespace_expr) =
          self.get_reexport_fake_namespace_object_fragments(ctxt, key, &import_var, mode.fake_type);
        ctxt.init_fragments.push(namespace_cache.boxed());
        ctxt.init_fragments.push(namespace_expr.boxed());
      }
      ExportMode::ReexportUndefined(mode) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let key = render_used_name(exports_info, runtime, &mode.name);

        let init_fragment = self
          .get_reexport_fragment(
            ctxt,
            "reexport non-default export from non-ESM",
            key,
            "undefined",
            ValueKey::Name,
          )
          .boxed();
        ctxt.init_fragments.push(init_fragment);
      }
      ExportMode::NormalReexport(mode) => {
        let imported_module = mg
          .module_identifier_by_dependency_id(&self.id)
          .expect("should have imported module identifier");
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        for item in mode.items {
          let NormalReexportItem {
            name,
            ids,
            hidden,
            checked,
            export_info: _,
          } = item;

          if hidden {
            continue;
          }

          let key = render_used_name(exports_info, runtime, &name);

          if checked {
            let key = InitFragmentKey::ESMImport(format!("reexport (checked) {import_var} {name}"));
            let runtime_condition = if mg.is_lazy_dependency(&self.id) {
              RuntimeCondition::Boolean(false)
            } else if let Some(connection) = mg.connection_by_dependency_id(self.id()) {
              filter_runtime(ctxt.runtime, |r| {
                connection.is_target_active(
                  mg,
                  r,
                  mg_cache,
                  &ctxt
                    .compilation
                    .build_module_graph_artifact
                    .side_effects_state_artifact,
                  exports_info_artifact,
                )
              })
            } else {
              RuntimeCondition::Boolean(true)
            };
            let stmt = self.get_conditional_reexport_statement(
              ctxt,
              name,
              &import_var,
              ids[0].clone(),
              ValueKey::UsedName(UsedName::Normal(ids.into())),
            );
            let is_async =
              ModuleGraph::is_async(&compilation.async_modules_artifact, &module_identifier);
            ctxt
              .init_fragments
              .push(Box::new(ConditionalInitFragment::new(
                stmt,
                if is_async {
                  InitFragmentStage::StageAsyncESMImports
                } else {
                  InitFragmentStage::StageESMImports
                },
                self.source_order,
                key,
                None,
                runtime_condition,
              )));
          } else {
            let exports_info = exports_info_artifact.get_exports_info_data(imported_module);
            let used_name = exports_info.get_used_name(exports_info_artifact, runtime, &ids);
            let init_fragment = self
              .get_reexport_fragment(ctxt, "reexport safe", key, &import_var, used_name.into())
              .boxed();
            ctxt.init_fragments.push(init_fragment);
          }
        }
      }
      ExportMode::DynamicReexport(mode) => {
        let mut ignored = mode.ignored;
        if let Some(hidden) = mode.hidden {
          ignored.extend(hidden);
        }
        let mut ignored = ignored.into_iter().collect::<Vec<_>>();
        ignored.sort_unstable();

        // A module can shadow Object even through injected bindings. Use the
        // ES2015 prototype setter inline and leave Object.create to the runtime.
        let use_runtime = !compilation
          .options
          .output
          .environment
          .supports_computed_property()
          || self.has_repeated_dynamic_reexports(mg, runtime, mg_cache, exports_info_artifact);
        let exports_name = module.get_exports_argument();
        let is_async =
          ModuleGraph::is_async(&compilation.async_modules_artifact, &module.identifier());
        let content = if use_runtime {
          let reexport = ctxt
            .runtime_template
            .render_runtime_globals(&RuntimeGlobals::REEXPORT);
          let exports = ctxt.runtime_template.render_exports_argument(exports_name);
          let ignored = render_dynamic_reexport_excluded(&ignored);
          format!("/* reexport */ {reexport}({exports}, {import_var}, {ignored});\n")
        } else {
          let environment = compilation.options.output.environment;
          let supports_arrow_function = environment.supports_arrow_function();
          let supports_const = environment.supports_const();
          let mut content = format!(
            r"
/* reexport */ var __rspack_reexport = {{ __proto__: null }};
/* reexport */ for( {} __rspack_import_key in {import_var}) ",
            if supports_const { "const" } else { "var" }
          );

          write_inline_dynamic_reexport_excluded_check(&mut content, &ignored);
          content += "__rspack_reexport[__rspack_import_key] =";
          if supports_arrow_function && supports_const {
            content += &format!("() => {import_var}[__rspack_import_key]");
          } else {
            content += &format!(
              "function(key) {{ return {import_var}[key]; }}.bind(0, __rspack_import_key)"
            );
          }
          content += &format!(
            r#"
/* reexport */ {}({}, __rspack_reexport);
"#,
            ctxt
              .runtime_template
              .render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
            ctxt.runtime_template.render_exports_argument(exports_name),
          );
          content
        };
        ctxt.init_fragments.push(
          NormalInitFragment::new(
            content,
            if is_async {
              InitFragmentStage::StageAsyncESMImports
            } else {
              InitFragmentStage::StageESMImports
            },
            self.source_order,
            InitFragmentKey::ESMDynamicReexport(import_var.to_string()),
            None,
          )
          .boxed(),
        );
      }
    }
  }

  fn has_repeated_dynamic_reexports(
    &self,
    module_graph: &ModuleGraph,
    runtime: Option<&RuntimeSpec>,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    let Some((_, dependencies)) = self.all_star_exports(module_graph) else {
      return false;
    };
    dependencies
      .iter()
      .filter_map(|dependency_id| {
        module_graph
          .dependency_by_id(dependency_id)
          .downcast_ref::<Self>()
      })
      .filter(|dependency| {
        matches!(
          dependency.get_mode(
            module_graph,
            runtime,
            module_graph_cache,
            exports_info_artifact,
          ),
          ExportMode::DynamicReexport(_)
        )
      })
      .take(DYNAMIC_REEXPORT_RUNTIME_THRESHOLD)
      .count()
      >= DYNAMIC_REEXPORT_RUNTIME_THRESHOLD
  }

  fn get_reexport_deferred_namespace_object_fragments(
    &self,
    ctxt: &mut TemplateContext,
    key: Atom,
    name: &str,
    target_module: ModuleIdentifier,
    exports_type: ExportsType,
  ) -> (NormalInitFragment, ESMExportInitFragment) {
    let TemplateContext {
      module,
      compilation,
      runtime_template,
      ..
    } = ctxt;
    let is_circular_module = compilation
      .circular_modules
      .is_circular_module(&module.identifier());
    let module_id = ChunkGraph::get_module_id(&compilation.module_ids_artifact, target_module);
    let mode = render_make_deferred_namespace_mode_from_exports_type(exports_type);
    let value = format!(
      "/* reexport deferred namespace object */ {name}_deferred_namespace_cache || ({name}_deferred_namespace_cache = {}({}, {}))",
      runtime_template.render_runtime_globals(&RuntimeGlobals::MAKE_DEFERRED_NAMESPACE_OBJECT),
      json_stringify(&module_id),
      mode
    );
    let export_map = vec![(key, ESMExportBinding::Getter(value.into()))];
    let cache_var = format!("var {name}_deferred_namespace_cache;\n");

    (
      NormalInitFragment::new(
        cache_var.clone(),
        InitFragmentStage::StageConstants,
        -1,
        InitFragmentKey::ESMDeferImportNamespaceObjectFragment(cache_var),
        None,
      ),
      ESMExportInitFragment::new(
        module.get_exports_argument(),
        export_map,
        is_circular_module,
      ),
    )
  }

  fn get_reexport_fragment(
    &self,
    ctxt: &mut TemplateContext,
    comment: &str,
    key: Atom,
    name: &str,
    value_key: ValueKey,
  ) -> ESMExportInitFragment {
    let return_value = Self::get_return_value(ctxt.runtime_template, name, value_key);
    let is_circular_module = ctxt
      .compilation
      .circular_modules
      .is_circular_module(&ctxt.module.identifier());
    let export_map = vec![(
      key,
      ESMExportBinding::Getter(concat_string!("/* ", comment, " */ ", return_value).into()),
    )];
    ESMExportInitFragment::new(
      ctxt.module.get_exports_argument(),
      export_map,
      is_circular_module,
    )
  }

  fn get_reexport_fake_namespace_object_fragments(
    &self,
    ctxt: &mut TemplateContext,
    key: Atom,
    name: &str,
    fake_type: u8,
  ) -> (NormalInitFragment, ESMExportInitFragment) {
    let TemplateContext {
      module,
      compilation,
      runtime_template,
      ..
    } = ctxt;
    let is_circular_module = compilation
      .circular_modules
      .is_circular_module(&module.identifier());
    let target = compilation
      .get_module_graph()
      .module_identifier_by_dependency_id(&self.id)
      .expect("namespace has a target");
    let ns = runtime_template.namespace_import(compilation, ctxt.data, *target, name, fake_type);
    let value = format!(r"/* reexport fake namespace object from non-ESM */ {ns}");
    let export_map = vec![(key, ESMExportBinding::Getter(value.into()))];
    let cache_var = format!("var {name}_namespace_cache;\n");

    (
      NormalInitFragment::new(
        cache_var.clone(),
        InitFragmentStage::StageConstants,
        -1,
        InitFragmentKey::ESMFakeNamespaceObjectFragment(cache_var),
        None,
      ),
      ESMExportInitFragment::new(
        module.get_exports_argument(),
        export_map,
        is_circular_module,
      ),
    )
  }

  fn get_return_value(
    runtime_template: &mut ModuleCodeTemplate,
    name: &str,
    value_key: ValueKey,
  ) -> String {
    match value_key {
      ValueKey::False => "/* unused export */ undefined".to_string(),
      ValueKey::Null => {
        runtime_template.mark_default_interop(name);
        concat_string!(name, "_default.a")
      }
      ValueKey::Name => name.to_owned(),
      ValueKey::UsedName(used) => match used {
        UsedName::Normal(used) => concat_string!(name, property_access(used, 0)),
        UsedName::Inlined(inlined) => {
          inlined.render(&to_normal_comment(&format!("inlined export {name}",)))
        }
      },
    }
  }

  fn get_conditional_reexport_statement(
    &self,
    ctxt: &mut TemplateContext<'_, '_>,
    key: Atom,
    name: &str,
    first_value_key: Atom,
    value_key: ValueKey,
  ) -> String {
    if matches!(value_key, ValueKey::False) {
      return "/* unused export */\n".to_string();
    }
    let TemplateContext {
      module,
      runtime_template,
      ..
    } = ctxt;
    let return_value = Self::get_return_value(runtime_template, name, value_key);
    let exports_name = module.get_exports_argument();
    let mut definition = String::new();
    runtime_template
      .push_export_property(
        &mut definition,
        &key,
        ["function() { return ", &return_value, "; }"],
      )
      .expect("should render re-export property");
    format!(
      "if({}({}, {})) {}({}, {{ {definition} }});\n",
      runtime_template.render_runtime_globals(&RuntimeGlobals::HAS_OWN_PROPERTY),
      name,
      rspack_util::json_stringify_str(&first_value_key),
      runtime_template.render_runtime_globals(&RuntimeGlobals::DEFINE_PROPERTY_GETTERS),
      runtime_template.render_exports_argument(exports_name),
    )
  }

  pub fn create_export_presence_mode(options: &JavascriptParserOptions) -> ExportPresenceMode {
    options
      .reexport_exports_presence
      .or(options.exports_presence)
      .unwrap_or(ExportPresenceMode::Error)
  }

  fn get_conflicting_star_exports_errors(
    &self,
    ids: &[Atom],
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    should_error: bool,
    diagnostics_context: &DependencyDiagnosticsContext,
  ) -> Option<Vec<Diagnostic>> {
    let create_error = |message: String| {
      let (severity, title) = if should_error {
        (Severity::Error, "ESModulesLinkingError")
      } else {
        (Severity::Warning, "ESModulesLinkingWarning")
      };
      let parent_module_identifier = module_graph
        .get_parent_module(&self.id)
        .expect("should have parent module for dependency");
      let mut error = if let Some(span) = self.range()
        && let Some(parent_module) = module_graph.module_by_identifier(parent_module_identifier)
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
      diagnostic.module_identifier = Some(*parent_module_identifier);
      diagnostic
    };

    if ids.is_empty()
      && self.name.is_none()
      && let Some(previous) = self.get_previous_star_exports(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        None,
      )
      && previous.names_len > 0
    {
      let active_exports = self.active_exports(module_graph);
      let imported_module = module_graph.get_module_by_dependency_id(&self.id)?;
      let exports_info = exports_info_artifact.get_exports_info_data(&imported_module.identifier());
      let mut conflicts: IndexMap<&str, Vec<&Atom>, BuildHasherDefault<FxHasher>> =
        IndexMap::default();
      for export_info in exports_info.exports().values() {
        if !matches!(export_info.provided(), Some(ExportProvided::Provided)) {
          continue;
        }
        let Some(name) = export_info.name() else {
          continue;
        };
        if name == "default" || active_exports.contains(name) {
          continue;
        }
        let Some(dependency_id) = previous.dependency_for_name(name) else {
          continue;
        };
        let Some(conflicting_module) = module_graph.get_module_by_dependency_id(dependency_id)
        else {
          continue;
        };
        if conflicting_module.identifier() == imported_module.identifier() {
          continue;
        }
        let exports_info =
          exports_info_artifact.get_exports_info_data(&conflicting_module.identifier());
        let Some(conflicting_export_info) = exports_info.named_exports(name) else {
          continue;
        };
        let Some(target) = get_terminal_binding(export_info, module_graph, exports_info_artifact)
        else {
          continue;
        };
        let Some(conflicting_target) =
          get_terminal_binding(conflicting_export_info, module_graph, exports_info_artifact)
        else {
          continue;
        };
        if target == conflicting_target {
          continue;
        }
        let Some(conflicting_dependency) = module_graph
          .dependency_by_id(dependency_id)
          .as_module_dependency()
        else {
          continue;
        };
        if let Some(list) = conflicts.get_mut(conflicting_dependency.request()) {
          list.push(name);
        } else {
          conflicts.insert(conflicting_dependency.request(), vec![name]);
        }
      }
      if !conflicts.is_empty() {
        return Some(conflicts.iter().map(|(request, exports)| {
          let msg = format!(
            "The requested module '{}' contains conflicting star exports for the {} {} with the previous requested module '{request}'",
            self.request(),
            if exports.len() > 1 { "names" } else { "name" },
            exports.iter().map(|e| format!("'{e}'")).collect::<Vec<_>>().join(", "),
          );
          create_error(msg)
        }).collect());
      }
    }
    None
  }
}

struct PreviousStarExports<'a> {
  assignments: StarExportAssignments,
  names_len: usize,
  dependencies: &'a [DependencyId],
}

impl PreviousStarExports<'_> {
  fn is_hidden(&self, name: &Atom, provided: bool) -> bool {
    let Some(provider) = self.assignments.redirects.get(name) else {
      return self.name_index(name).is_some();
    };
    let index = self.dependencies.len();
    if provided {
      *provider != Some(index)
    } else {
      // An unknown CommonJS export is still checked at runtime unless an
      // earlier non-circular star has already provided it.
      provider.is_some_and(|i| i < index)
    }
  }

  fn name_index(&self, name: &Atom) -> Option<usize> {
    self
      .assignments
      .names
      .get_index_of(name)
      .filter(|&index| index < self.names_len)
  }

  fn dependency_for_name(&self, name: &Atom) -> Option<&DependencyId> {
    let index = self.name_index(name)?;
    // Each boundary is exclusive. Stars that add no names repeat the previous boundary.
    let provider =
      self.assignments.boundaries[..self.dependencies.len()].partition_point(|&end| end <= index);
    self.dependencies.get(provider)
  }
}

#[cacheable_dyn]
impl DependencyCodeGeneration for ESMExportImportedSpecifierDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &rspack_core::Compilation,
    runtime: Option<&RuntimeSpec>,
  ) {
    // Case: `export { value } from "./file.js"` where `value` is an inlinable
    // const export. The reexport template renders the imported module's
    // get_used_name(...) result directly. When that result is inlined, the
    // connection can be inactive and get_module_graph_hash may skip the imported
    // module's exports_info, so hash the inline value here to invalidate stale
    // generated reexport code when the target const changes.
    let module_graph = compilation.get_module_graph();
    module_graph.is_lazy_dependency(&self.id).hash(hasher);
    let ExportMode::NormalReexport(mode) = self.get_mode(
      module_graph,
      runtime,
      &compilation.module_graph_cache_artifact,
      &compilation.exports_info_artifact,
    ) else {
      return;
    };
    let Some(imported_module) = module_graph.module_identifier_by_dependency_id(&self.id) else {
      return;
    };
    let exports_info = compilation
      .exports_info_artifact
      .get_exports_info_data(imported_module);

    for item in mode.items {
      if item.hidden || item.checked {
        continue;
      }
      if let Some(inlined) =
        exports_info.get_inlined_used_name(&compilation.exports_info_artifact, runtime, &item.ids)
      {
        item.name.hash(hasher);
        item.ids.hash(hasher);
        inlined.hash(hasher);
      }
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(ESMExportImportedSpecifierDependencyTemplate::template_type())
  }
}

impl ESMExportImportedSpecifierDependency {
  pub(crate) fn get_exports_with_star_assignments(
    &self,
    mg: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    star_assignments: &OnceCell<StarExportAssignments>,
  ) -> Option<ExportsSpec> {
    let mode = self.get_mode_inner(
      mg,
      module_graph_cache,
      exports_info_artifact,
      None,
      Some(star_assignments),
    );
    self.get_exports_from_mode(mg, mode)
  }

  fn get_exports_from_mode(&self, mg: &ModuleGraph, mode: ExportMode) -> Option<ExportsSpec> {
    match mode {
      ExportMode::Missing | ExportMode::LazyMake => None,
      ExportMode::Unused => {
        // https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/dependencies/HarmonyExportImportedSpecifierDependency.js#L630-L742
        unreachable!()
      }
      ExportMode::EmptyStar(mode) => Some(ExportsSpec {
        exports: ExportsOfExportsSpec::Names(vec![]),
        hide_export: mode.hidden,
        dependencies: smallvec::smallvec![
          *mg
            .module_identifier_by_dependency_id(self.id())
            .expect("should have module"),
        ],
        ..Default::default()
      }),
      ExportMode::ReexportDynamicDefault(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Value(vec![
              JS_DEFAULT_KEYWORD.clone(),
            ])),
            from: from.map(|connection| connection.dependency_id),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
      ExportMode::ReexportNamedDefault(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Value(vec![
              JS_DEFAULT_KEYWORD.clone(),
            ])),
            from: from.map(|connection| connection.dependency_id),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
      ExportMode::ReexportNamespaceObject(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Null),
            from: from.map(|connection| connection.dependency_id),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
      ExportMode::ReexportFakeNamespaceObject(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Null),
            default_points_to_self: Some(true),
            from: from.map(|connection| connection.dependency_id),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
      ExportMode::ReexportUndefined(mode) => Some(ExportsSpec {
        exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::String(mode.name)]),
        dependencies: smallvec::smallvec![
          *mg
            .module_identifier_by_dependency_id(self.id())
            .expect("should have module id"),
        ],
        ..Default::default()
      }),
      ExportMode::NormalReexport(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          priority: Some(1),
          exports: ExportsOfExportsSpec::Names(
            mode
              .items
              .into_iter()
              .map(|item| {
                ExportNameOrSpec::ExportSpec(ExportSpec {
                  name: item.name,
                  from: from.map(|connection| connection.dependency_id),
                  export: Some(rspack_core::Nullable::Value(item.ids)),
                  hidden: Some(item.hidden),
                  ..Default::default()
                })
              })
              .collect::<Vec<_>>(),
          ),
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
      ExportMode::DynamicReexport(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::UnknownExports,
          from: from.map(|connection| connection.dependency_id),
          can_mangle: Some(false),
          hide_export: mode.hidden.clone(),
          exclude_exports: {
            let mut exclude_exports = mode.ignored;
            if let Some(hidden) = mode.hidden {
              exclude_exports.extend(hidden);
            }
            Some(exclude_exports)
          },
          dependencies: smallvec::smallvec![*from.expect("should have module").module_identifier()],
          ..Default::default()
        })
      }
    }
  }
}

#[cacheable_dyn]
impl Dependency for ESMExportImportedSpecifierDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn loc(&self) -> Option<DependencyLocation> {
    self.loc.clone()
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::EsmExportImportedSpecifier
  }

  fn get_phase(&self) -> ImportPhase {
    self.phase
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    self.attributes.as_ref()
  }

  fn get_exports(
    &self,
    mg: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    let mode = self.get_mode(mg, None, module_graph_cache, exports_info_artifact);
    self.get_exports_from_mode(mg, mode)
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

  fn source_order(&self) -> Option<i32> {
    Some(self.source_order)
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
    let ids = self.get_ids(module_graph);
    if let Some(should_error) = self
      .export_presence_mode
      .get_effective_export_presence(module.as_ref())
    {
      let mut diagnostics = Vec::new();
      // don't need to check the import specifier is existed or not when name is None (export *)
      if let Some(name) = &self.name
        && let Some(error) = esm_import_dependency_get_linking_error(
          self,
          module,
          ids,
          module_graph,
          module_graph_cache,
          exports_info_artifact,
          name,
          true,
          should_error,
          diagnostics_context,
        )
      {
        diagnostics.push(error);
      }
      if let Some(errors) = self.get_conflicting_star_exports_errors(
        ids,
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        should_error,
        diagnostics_context,
      ) {
        diagnostics.extend(errors);
      }
      return Some(diagnostics);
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
    let runtime = runtime.map(|r| r.spec);
    let mode = self.get_mode(
      module_graph,
      runtime,
      module_graph_cache,
      exports_info_artifact,
    );
    match mode {
      ExportMode::Missing
      | ExportMode::LazyMake
      | ExportMode::Unused
      | ExportMode::EmptyStar(_)
      | ExportMode::ReexportUndefined(_) => create_no_exports_referenced(),
      ExportMode::ReexportDynamicDefault(_) | ExportMode::DynamicReexport(_) => {
        create_exports_object_referenced()
      }
      ExportMode::ReexportNamedDefault(ExportModeReexportNamedDefault {
        ref partial_namespace_export_info,
        ..
      })
      | ExportMode::ReexportNamespaceObject(ExportModeReexportNamespaceObject {
        ref partial_namespace_export_info,
        ..
      })
      | ExportMode::ReexportFakeNamespaceObject(ExportModeFakeNamespaceObject {
        ref partial_namespace_export_info,
        ..
      }) => {
        let mut referenced_exports = vec![];
        collect_referenced_export_items(
          exports_info_artifact,
          runtime,
          &mut referenced_exports,
          vec![],
          Some(partial_namespace_export_info.as_data(exports_info_artifact)),
          &mut Default::default(),
        );
        referenced_exports
          .into_iter()
          .map(ReferencedExport::from)
          .collect::<Vec<_>>()
      }
      ExportMode::NormalReexport(mode) => {
        let mut referenced_exports = vec![];
        for item in &mode.items {
          if item.hidden {
            continue;
          }
          collect_referenced_export_items(
            exports_info_artifact,
            runtime,
            &mut referenced_exports,
            item.ids.iter().collect(),
            Some(item.export_info.as_data(exports_info_artifact)),
            &mut Default::default(),
          );
        }
        referenced_exports
          .into_iter()
          .map(ReferencedExport::from)
          .collect::<Vec<_>>()
      }
    }
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::Transitive
  }

  fn forward_id(&self) -> ForwardId {
    let is_star_export = self.name.is_none();
    if is_star_export {
      ForwardId::All
    } else if let Some(id) = self.ids.as_slice().first() {
      ForwardId::Id(id.clone())
    } else {
      ForwardId::All
    }
  }

  fn lazy_role(&self) -> Option<LazyRole> {
    Some(match &self.name {
      Some(name) => LazyRole::NamedReexport(name.clone()),
      None => LazyRole::StarReexport,
    })
  }
}

#[cacheable_dyn]
impl ModuleDependency for ESMExportImportedSpecifierDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }

  fn get_condition(&self) -> Option<DependencyCondition> {
    Some(ESM_EXPORT_IMPORTED_SPECIFIER_DEPENDENCY_CONDITION.clone())
  }
}

enum ValueKey {
  False,
  Null,
  Name,
  UsedName(UsedName),
}

impl From<Option<UsedName>> for ValueKey {
  fn from(value: Option<UsedName>) -> Self {
    match value {
      None => Self::False,
      Some(used) => Self::UsedName(used),
    }
  }
}

impl AsContextDependency for ESMExportImportedSpecifierDependency {}

// A batch reads one snapshot. A barrel can keep its current target or
// switch to an earlier provider in the same round as its neighbors.
enum StarTargets {
  Current,
  IncludingEarlierStars,
}

struct StarExportResolver<'a> {
  graph: &'a ModuleGraph,
  artifact: &'a ExportsInfoArtifact,
  parent: ModuleIdentifier,
  reexporters: OnceCell<IdentifierSet>,
  alternatives: IdentifierMap<Vec<(usize, ModuleIdentifier)>>,
}

impl StarExportResolver<'_> {
  // All sources are reachable from the parent. Only a source with a path
  // back can share its cycle. Compute this once per assignment, across names.
  fn reexporters(graph: &ModuleGraph, parent: ModuleIdentifier) -> IdentifierSet {
    let mut seen = IdentifierSet::default();
    let mut pending = vec![parent];
    while let Some(id) = pending.pop() {
      for edge in graph.get_incoming_connections(&id) {
        if let Some(from) = edge.original_module_identifier
          && matches!(
            graph
              .dependency_by_id(&edge.dependency_id)
              .dependency_type(),
            DependencyType::EsmExportImportedSpecifier
          )
          && seen.insert(from)
        {
          pending.push(from);
        }
      }
    }
    seen
  }

  fn reaches_parent(
    &mut self,
    source: ModuleIdentifier,
    name: &Atom,
    targets: StarTargets,
  ) -> bool {
    let graph = self.graph;
    let reexporters = self
      .reexporters
      .get_or_init(|| Self::reexporters(graph, self.parent));
    if !reexporters.contains(&source) {
      return false;
    }
    let mut pending = vec![(source, name.clone())];
    let mut seen = SsoHashSet::new();
    while let Some((module, binding)) = pending.pop() {
      if module == self.parent && &binding == name {
        return true;
      }
      let info = self
        .artifact
        .get_exports_info_data(&module)
        .get_read_only_export_info(&binding);
      if !info.is_reexport() || !seen.insert(info.id()) {
        continue;
      }
      // Inspect one live ESM edge at a time, including aliases. A CommonJS
      // assignment can copy a value from a partially initialized module.
      let Some(GetTargetResult::Target(t)) = get_target(info, graph, self.artifact, &|_| false)
      else {
        continue;
      };
      let (Some(dep), Some([id])) = (
        graph
          .dependency_by_id(&t.dependency)
          .downcast_ref::<ESMExportImportedSpecifierDependency>(),
        t.export.as_deref(),
      ) else {
        continue;
      };
      if reexporters.contains(&t.module) {
        pending.push((t.module, id.clone()));
      }
      if matches!(targets, StarTargets::IncludingEarlierStars)
        && let Some(index) = dep.star_export_index.filter(|&i| i > 0)
        && let Some((barrel, stars)) = dep.all_star_exports(graph)
      {
        let choices = self.alternatives.entry(barrel).or_insert_with(|| {
          stars
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
              let module = *graph.module_identifier_by_dependency_id(d)?;
              reexporters.contains(&module).then_some((i, module))
            })
            .collect()
        });
        for &(i, candidate) in choices.iter() {
          if i >= index {
            break;
          }
          let exports = self.artifact.get_exports_info_data(&candidate);
          if let Some(info) = exports.named_exports(id)
            && matches!(info.provided(), Some(ExportProvided::Provided))
          {
            pending.push((candidate, id.clone()));
          }
        }
      }
    }
    false
  }
}

/// Record the first declaration for diagnostics and any redirects for emission.
fn determine_export_assignments(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  parent: ModuleIdentifier,
  dependencies: &[DependencyId],
) -> StarExportAssignments {
  // https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/dependencies/HarmonyExportImportedSpecifierDependency.js#L109
  // JS `Set` keeps insertion order, so use `IndexAtomSet` to match its behavior.
  // Pre-compute capacity: sum up export counts across all dependencies to avoid rehashing
  let estimated_capacity: usize = dependencies
    .iter()
    .filter_map(|dep| module_graph.module_identifier_by_dependency_id(dep))
    .map(|mid| {
      exports_info_artifact
        .get_exports_info_data(mid)
        .exports()
        .len()
    })
    .sum();

  let mut names = IndexAtomSet::with_capacity(estimated_capacity);
  let mut dependency_indices = Vec::with_capacity(dependencies.len());

  let mut resolver = StarExportResolver {
    graph: module_graph,
    artifact: exports_info_artifact,
    parent,
    reexporters: OnceCell::new(),
    alternatives: IdentifierMap::default(),
  };
  let mut redirects = rustc_hash::FxHashMap::default();
  let parent_exports = exports_info_artifact.get_exports_info_data(&parent);
  for (index, dependency) in dependencies.iter().enumerate() {
    if let Some(module_identifier) = module_graph.module_identifier_by_dependency_id(dependency) {
      let exports_info = exports_info_artifact.get_exports_info_data(module_identifier);

      for export_info in exports_info.exports().values() {
        let name = export_info.name().expect("export name is empty");
        if name == "default" || !matches!(export_info.provided(), Some(ExportProvided::Provided)) {
          continue;
        }
        let (position, first) = names.insert_full(name.clone());
        if *module_identifier == parent
          || export_info.is_reexport()
            && resolver.reaches_parent(*module_identifier, name, StarTargets::Current)
        {
          if first {
            redirects.insert(name.clone(), None);
          }
          continue;
        }
        if first {
          continue;
        }
        if !matches!(redirects.get(name), Some(None)) {
          // An established provider wins only if taking the earlier star
          // would send this same binding back to the parent.
          let Some(current) = parent_exports.named_exports(name) else {
            continue;
          };
          if current.target().len() != 1 || !current.target().contains_key(&Some(*dependency)) {
            continue;
          }
          let preferred = redirects
            .get(name)
            .copied()
            .flatten()
            .unwrap_or_else(|| dependency_indices.partition_point(|&end| end <= position));
          let Some(source) =
            module_graph.module_identifier_by_dependency_id(&dependencies[preferred])
          else {
            continue;
          };
          if !resolver.reaches_parent(*source, name, StarTargets::IncludingEarlierStars) {
            continue;
          }
        }
        redirects.insert(name.clone(), Some(index));
      }
    }
    dependency_indices.push(names.len());
  }

  Arc::new(DetermineExportAssignments {
    names,
    boundaries: dependency_indices,
    redirects,
  })
}

#[derive(Debug, Clone, Default)]
pub struct ESMExportImportedSpecifierDependencyTemplate;

impl ESMExportImportedSpecifierDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::EsmExportImportedSpecifier)
  }
}

impl DependencyTemplate for ESMExportImportedSpecifierDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    _source: &mut TemplateReplaceSource,
    code_generatable_context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .expect("ESMExportImportedSpecifierDependencyTemplate should only be used for ESMExportImportedSpecifierDependency");
    let TemplateContext {
      compilation,
      runtime,
      concatenation_scope,
      ..
    } = code_generatable_context;

    let module_graph = compilation.get_module_graph();
    let module_graph_cache = &compilation.module_graph_cache_artifact;
    let exports_info_artifact = &compilation.exports_info_artifact;
    let mode = dep.get_mode(
      module_graph,
      *runtime,
      module_graph_cache,
      exports_info_artifact,
    );

    if let Some(scope) = concatenation_scope {
      if let ExportMode::ReexportUndefined(mode) = mode {
        scope.register_raw_export(
          mode.name,
          rspack_core::ConcatenatedExport::Value(
            "/* reexport non-default export from non-ESM */ undefined".into(),
          ),
        );
      };

      return;
    }

    if !matches!(
      mode,
      ExportMode::LazyMake | ExportMode::Unused | ExportMode::EmptyStar(_)
    ) {
      dep.add_export_fragments(code_generatable_context, mode);
    }
  }
}

fn render_used_name(
  exports_info: &ExportsInfoData,
  runtime: Option<&RuntimeSpec>,
  name: &Atom,
) -> Atom {
  match exports_info
    .get_read_only_export_info(name)
    .get_used_name(Some(name), runtime)
  {
    None => "/* unused export */ undefined".into(),
    Some(rspack_core::UsedNameItem::Str(key)) => key,
    _ => unreachable!("export should only have one name"),
  }
}

fn write_inline_dynamic_reexport_excluded_check(content: &mut String, values: &[Atom]) {
  match values.len() {
    0 => {}
    1..=DYNAMIC_REEXPORT_INLINE_COMPARISON_THRESHOLD => {
      content.push_str("if(");
      for (index, item) in values.iter().enumerate() {
        if index > 0 {
          content.push_str(" && ");
        }
        content.push_str("__rspack_import_key !== ");
        content.push_str(&rspack_util::json_stringify_str(item));
      }
      content.push_str(") ");
    }
    _ => {
      content.push_str("if(");
      content.push_str(&json_stringify(values));
      content.push_str(".indexOf(__rspack_import_key) < 0) ");
    }
  }
}

fn render_dynamic_reexport_excluded(values: &[Atom]) -> String {
  match values.len() {
    0 => "0".to_string(),
    1 => rspack_util::json_stringify_str(
      values
        .iter()
        .next()
        .expect("single excluded reexport should exist"),
    ),
    _ => json_stringify(values),
  }
}

struct ESMExportImportedSpecifierDependencyCondition;

static ESM_EXPORT_IMPORTED_SPECIFIER_DEPENDENCY_CONDITION: LazyLock<DependencyCondition> =
  LazyLock::new(|| DependencyCondition::new(ESMExportImportedSpecifierDependencyCondition));

impl DependencyConditionFn for ESMExportImportedSpecifierDependencyCondition {
  fn get_connection_state(
    &self,
    connection: &rspack_core::ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    let dependency = module_graph.dependency_by_id(&connection.dependency_id);
    let dependency = dependency
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .expect("should be ESMExportImportedSpecifierDependency");
    let mode = dependency.get_mode(
      module_graph,
      runtime,
      module_graph_cache,
      exports_info_artifact,
    );
    if matches!(mode, ExportMode::Unused | ExportMode::EmptyStar(_)) {
      return ConnectionState::Active(false);
    }
    if connection_active_inline_value_for_esm_export_imported_specifier(
      &mode,
      connection,
      runtime,
      module_graph,
      exports_info_artifact,
    ) {
      return ConnectionState::Active(true);
    }
    inlined_import_state(
      connection,
      runtime,
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }
}
