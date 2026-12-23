use std::{
  cell::OnceCell,
  collections::VecDeque,
  hash::BuildHasherDefault,
  sync::{Arc, LazyLock},
};

use indexmap::IndexMap;
use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsOption, AsPreset, AsVec},
};
use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  AsContextDependency, ChunkGraph, ConditionalInitFragment, ConnectionState, DependenciesBlock,
  Dependency, DependencyCategory, DependencyCodeGeneration, DependencyCondition,
  DependencyConditionFn, DependencyDiagnosticsContext, DependencyId, DependencyLocation,
  DependencyRange, DependencyTemplate, DependencyTemplateType, DependencyType,
  DetermineExportAssignmentsValue, ESMExportBinding, ESMExportInitFragment, ExportInfoData,
  ExportMode, ExportModeDynamicReexport, ExportModeEmptyStar, ExportModeFakeNamespaceObject,
  ExportModeNormalReexport, ExportModeReexportDynamicDefault, ExportModeReexportNamedDefault,
  ExportModeReexportNamespaceObject, ExportModeReexportUndefined, ExportModeUnused,
  ExportNameOrSpec, ExportPresenceMode, ExportProvided, ExportSpec, ExportsInfoArtifact,
  ExportsInfoData, ExportsOfExportsSpec, ExportsSpec, ExportsType, ForwardId, GetTargetResult,
  ImportAttributes, ImportPhase, InitFragmentExt, InitFragmentKey, InitFragmentStage,
  JavascriptParserOptions, LazyRole, ModuleCodeTemplate, ModuleDependency, ModuleGraph,
  ModuleGraphCacheArtifact, ModuleIdentifier, NormalInitFragment, NormalReexportItem,
  ReferencedExport, ResourceIdentifier, RuntimeCondition, RuntimeGlobals, RuntimeSpec,
  SideEffectsStateArtifact, StarReexportsInfo, TemplateContext, TemplateReplaceSource,
  TerminalBinding, UsageState, UsedName, collect_referenced_export_items,
  create_exports_object_referenced, create_no_exports_referenced, filter_runtime, get_exports_type,
  get_runtime_key, get_target, get_terminal_binding, property_access,
  render_make_deferred_namespace_mode_from_exports_type, to_normal_comment,
};
use rspack_error::{Diagnostic, Error, Severity};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::IndexAtomMap;
use rspack_util::{concat_string, json_stringify};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet, FxHasher};
use smallvec::{SmallVec, smallvec};

use super::{
  ESMExportSpecifierDependency, esm_import_dependency::esm_import_dependency_get_linking_error,
  esm_import_dependency_apply,
};
use crate::{Atom, connection_active_inline_value_for_esm_export_imported_specifier};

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
  #[cacheable(with=AsVec<AsPreset>)]
  ids: Vec<Atom>,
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
    ids: Vec<Atom>,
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
      ids,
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
    let key = (self.id, runtime.map(|r| get_runtime_key(r).clone()));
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
    let name = self.name.clone();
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

    if let Some(name) = name {
      let exports_info = exports_info_artifact.get_exports_info_data(parent_module);
      if !exports_info
        .get_read_only_export_info(&name)
        .is_used(runtime)
      {
        return ExportMode::Unused(ExportModeUnused { name: "*".into() });
      }

      let imported_exports_type = get_exports_type(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        id,
        parent_module,
      );
      let ids = self.get_ids(module_graph);

      // Special handling for reexporting the default export
      // from non-namespace modules
      if ids.first().map(|item| item.as_ref()) == Some("default") {
        match imported_exports_type {
          ExportsType::Dynamic => {
            return ExportMode::ReexportDynamicDefault(ExportModeReexportDynamicDefault { name });
          }
          ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
            return ExportMode::ReexportNamedDefault(ExportModeReexportNamedDefault {
              partial_namespace_export_info: exports_info.get_read_only_export_info(&name).id(),
              name,
            });
          }
          _ => {}
        }
      }

      // reexporting with a fixed name
      let export_info = exports_info.get_read_only_export_info(&name).id();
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
          ExportsType::DefaultOnly => {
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
      return ExportMode::Unused(ExportModeUnused { name: "*".into() });
    }

    // export * from
    let StarReexportsInfo {
      exports,
      checked,
      ignored_exports,
      hidden,
    } = self.get_star_reexports_with_assignments(
      module_graph,
      exports_info_artifact,
      runtime,
      exports_info,
      imported_module_identifier,
      self.get_star_assignments(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        shared_star_assignments,
      ),
    );

    let Some(exports) = exports else {
      return ExportMode::DynamicReexport(Box::new(ExportModeDynamicReexport {
        ignored: ignored_exports,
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
      self.get_star_assignments(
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
    stars: Option<StarExportView<'_>>,
  ) -> StarReexportsInfo {
    let imported_exports_info =
      exports_info_artifact.get_exports_info_data(imported_module_identifier);

    // A self re-export can never introduce a binding, even for dynamic exports.
    if exports_info.id() == imported_exports_info.id() {
      return StarReexportsInfo {
        exports: Some(HashSet::default()),
        ..Default::default()
      };
    }

    let no_extra_exports = matches!(
      imported_exports_info.other_exports_info().provided(),
      Some(ExportProvided::NotProvided)
    );
    let no_extra_imports = matches!(
      exports_info.other_exports_info().get_used(runtime),
      UsageState::Unused
    );

    let ignored_exports: HashSet<Atom> = {
      let mut e = self.active_exports(module_graph).clone();
      e.insert("default".into());
      e
    };

    if !no_extra_exports && !no_extra_imports {
      // An explicit name can be supplied by a star that also has unknown
      // exports. Apply the same choice as for a fully static provider.
      let hidden_exports = stars.as_ref().map(|stars| {
        let mut hidden = stars
          .assignments
          .0
          .iter()
          .take(stars.previous_names_len)
          .filter(|(name, provider)| {
            **provider != stars.previous_dependencies.len() && !ignored_exports.contains(*name)
          })
          .map(|(name, _)| name.clone())
          .collect::<HashSet<_>>();
        for export in imported_exports_info.exports().values() {
          if let Some(name) = export.name()
            && matches!(export.provided(), Some(ExportProvided::Provided))
            && !ignored_exports.contains(name)
            && stars.is_hidden(name, export.provided())
          {
            hidden.insert(name.clone());
          }
        }
        hidden
      });
      return StarReexportsInfo {
        ignored_exports,
        hidden: hidden_exports,
        ..Default::default()
      };
    }

    let mut exports = HashSet::default();
    let mut checked = HashSet::default();
    let mut hidden = HashSet::default();

    // When both sides are known, scan the smaller set. A wide barrel can have
    // thousands of names while each star contributes just one.
    if no_extra_imports
      && (!no_extra_exports
        || exports_info.exports().len() <= imported_exports_info.exports().len())
    {
      for export_info in exports_info.exports().values() {
        let export_name = export_info.name().expect("should have export name");
        if ignored_exports.contains(export_name) || !export_info.is_used(runtime) {
          continue;
        }

        let imported_export_info = imported_exports_info.get_read_only_export_info(export_name);
        if matches!(
          imported_export_info.provided(),
          Some(ExportProvided::NotProvided)
        ) {
          continue;
        }

        if stars
          .as_ref()
          .is_some_and(|s| s.is_hidden(export_name, imported_export_info.provided()))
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
        if ignored_exports.contains(imported_export_info_name)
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
        if stars
          .as_ref()
          .is_some_and(|s| s.is_hidden(imported_export_info_name, imported_export_info.provided()))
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
      ignored_exports,
      exports: Some(exports),
      checked: Some(checked),
      hidden: stars.map(|_| hidden),
    }
  }

  fn get_star_assignments<'a>(
    &self,
    module_graph: &'a ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    shared_star_assignments: Option<&OnceCell<StarExportAssignments>>,
  ) -> Option<StarExportView<'a>> {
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
    Some(StarExportView {
      previous_names_len: assignments.1[..index].last().copied().unwrap_or_default(),
      assignments,
      previous_dependencies: &dependencies[..index],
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
    match mode {
      ExportMode::Missing | ExportMode::LazyMake | ExportMode::EmptyStar(_) => {
        ctxt.init_fragments.push(
          NormalInitFragment::new(
            "/* empty/unused ESM star reexport */\n".to_string(),
            InitFragmentStage::StageESMExports,
            1,
            InitFragmentKey::ESMEmptyReexport(import_var),
            None,
          )
          .boxed(),
        );
      }
      ExportMode::Unused(ExportModeUnused { name }) => ctxt.init_fragments.push(
        NormalInitFragment::new(
          to_normal_comment(&format!("unused reexport {name}")),
          InitFragmentStage::StageESMExports,
          1,
          InitFragmentKey::ESMUnusedReexport(import_var),
          None,
        )
        .boxed(),
      ),
      ExportMode::ReexportDynamicDefault(ExportModeReexportDynamicDefault { name }) => {
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let used_name =
          exports_info.get_used_name(exports_info_artifact, runtime, std::slice::from_ref(&name));
        let key = render_used_name(used_name.as_ref());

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
        let used_name = exports_info.get_used_name(
          exports_info_artifact,
          runtime,
          std::slice::from_ref(&mode.name),
        );
        let key = render_used_name(used_name.as_ref());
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
        let used_name = exports_info.get_used_name(
          exports_info_artifact,
          runtime,
          std::slice::from_ref(&mode.name),
        );
        let key = render_used_name(used_name.as_ref());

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
        // TODO: reexport fake namespace object
        let exports_info = exports_info_artifact.get_exports_info_data(&module_identifier);
        let used_name = exports_info.get_used_name(
          exports_info_artifact,
          runtime,
          std::slice::from_ref(&mode.name),
        );
        let key = render_used_name(used_name.as_ref());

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
        let used_name = exports_info.get_used_name(
          exports_info_artifact,
          runtime,
          std::slice::from_ref(&mode.name),
        );
        let key = render_used_name(used_name.as_ref());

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

          let used_name =
            exports_info.get_used_name(exports_info_artifact, runtime, std::slice::from_ref(&name));
          let key = render_used_name(used_name.as_ref());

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
            InitFragmentKey::ESMDynamicReexport(import_var),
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
    let value = format!(
      r"/* reexport fake namespace object from non-ESM */ {name}_namespace_cache || ({name}_namespace_cache = {}({name}{}))",
      runtime_template.render_runtime_globals(&RuntimeGlobals::CREATE_FAKE_NAMESPACE_OBJECT),
      if fake_type == 0 {
        String::new()
      } else {
        format!(", {fake_type}")
      }
    );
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
      && self.star_export_index.is_some_and(|index| index > 0)
      && let Some(stars) = self.get_star_assignments(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        None,
      )
      && stars.previous_names_len > 0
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
        let Some(dependency_id) = stars.previous_dependency(name) else {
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
        // Resolution can stop at a barrel with multiple dynamic stars. Its
        // placeholder is not a distinct binding if it forwards the other star.
        let forwards_other = |binding: &TerminalBinding, export: &ExportInfoData, other| {
          let TerminalBinding::ExportInfo(id) = binding else {
            return false;
          };
          let info = id.as_data(exports_info_artifact);
          if !matches!(info.provided(), Some(ExportProvided::Unknown))
            || info.get_max_target().len() < 2
          {
            return false;
          }
          let Some(GetTargetResult::Target(resolved)) =
            get_target(export, module_graph, exports_info_artifact, &|_| true)
          else {
            return false;
          };
          let Some(module) = module_graph.module_by_identifier(&resolved.module) else {
            return false;
          };
          resolved.export.as_deref() == Some(std::slice::from_ref(name))
            && has_reexport_path(
              module_graph,
              other,
              &module.build_info().all_star_exports,
              Some(name),
            )
        };
        if forwards_other(&target, export_info, conflicting_module.identifier())
          || forwards_other(
            &conflicting_target,
            conflicting_export_info,
            imported_module.identifier(),
          )
        {
          continue;
        }
        // Two different export names can refer to one local declaration.
        if let Some(binding) = local_export_binding(
          module_graph,
          exports_info_artifact,
          imported_module.identifier(),
          export_info,
        ) && Some(binding)
          == local_export_binding(
            module_graph,
            exports_info_artifact,
            conflicting_module.identifier(),
            conflicting_export_info,
          )
        {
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

fn local_export_binding<'a>(
  module_graph: &'a ModuleGraph,
  exports_info: &ExportsInfoArtifact,
  module: ModuleIdentifier,
  export: &ExportInfoData,
) -> Option<(ModuleIdentifier, &'a Atom)> {
  let target;
  let (module, name) = if export.terminal_binding() {
    (module, export.name()?)
  } else {
    let GetTargetResult::Target(resolved) =
      get_target(export, module_graph, exports_info, &|_| true)?
    else {
      return None;
    };
    target = resolved;
    let [name] = target.export.as_deref()? else {
      return None;
    };
    (target.module, name)
  };
  module_graph
    .module_by_identifier(&module)?
    .get_dependencies()
    .iter()
    .find_map(|dep| {
      let dep = dep.downcast_ref::<ESMExportSpecifierDependency>()?;
      (dep.name == *name).then_some((module, &dep.value))
    })
}

struct StarExportView<'a> {
  assignments: StarExportAssignments,
  previous_names_len: usize,
  previous_dependencies: &'a [DependencyId],
}

impl StarExportView<'_> {
  fn is_hidden(&self, name: &Atom, provided: Option<ExportProvided>) -> bool {
    if matches!(provided, Some(ExportProvided::Provided)) {
      self
        .assignments
        .0
        .get(name)
        .is_some_and(|&provider| provider != self.previous_dependencies.len())
    } else {
      // Dynamic re-exports still test properties at runtime in source order.
      self.previous_name_index(name).is_some()
    }
  }

  fn previous_name_index(&self, name: &Atom) -> Option<usize> {
    self
      .assignments
      .0
      .get_index_of(name)
      .filter(|&index| index < self.previous_names_len)
  }

  fn previous_dependency(&self, name: &Atom) -> Option<&DependencyId> {
    // Diagnostics compare against the first declaration even if a cycle
    // requires a different provider for code generation.
    let index = self.previous_name_index(name)?;
    let provider =
      self.assignments.1[..self.previous_dependencies.len()].partition_point(|&end| end <= index);
    self.previous_dependencies.get(provider)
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
    let mode = self.get_mode(
      module_graph,
      runtime,
      &compilation.module_graph_cache_artifact,
      &compilation.exports_info_artifact,
    );
    let ExportMode::NormalReexport(mode) = mode else {
      if let ExportMode::DynamicReexport(dynamic) = mode
        && let Some(hidden) = dynamic.hidden
      {
        let mut hidden = hidden.into_iter().collect::<Vec<_>>();
        hidden.sort_unstable();
        hidden.hash(hasher);
      }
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
      // A rebuild can change the selected provider without changing any
      // provided or used names in the module graph hash.
      if let Some(index) = self.star_export_index {
        index.hash(hasher);
        item.name.hash(hasher);
      }
      if let Some(UsedName::Inlined(inlined)) =
        exports_info.get_used_name(&compilation.exports_info_artifact, runtime, &item.ids)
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
      ExportMode::Unused(_) => {
        // https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/dependencies/HarmonyExportImportedSpecifierDependency.js#L630-L742
        unreachable!()
      }
      ExportMode::EmptyStar(mode) => Some(ExportsSpec {
        exports: ExportsOfExportsSpec::Names(vec![]),
        hide_export: mode.hidden,
        dependencies: Some(vec![
          *mg
            .module_identifier_by_dependency_id(self.id())
            .expect("should have module"),
        ]),
        ..Default::default()
      }),
      ExportMode::ReexportDynamicDefault(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Value(vec![Atom::from("default")])),
            from: from.cloned(),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
          ..Default::default()
        })
      }
      ExportMode::ReexportNamedDefault(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Value(vec![Atom::from("default")])),
            from: from.cloned(),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
          ..Default::default()
        })
      }
      ExportMode::ReexportNamespaceObject(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::ExportSpec(ExportSpec {
            name: mode.name,
            export: Some(rspack_core::Nullable::Null),
            from: from.cloned(),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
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
            from: from.cloned(),
            ..Default::default()
          })]),
          priority: Some(1),
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
          ..Default::default()
        })
      }
      ExportMode::ReexportUndefined(mode) => Some(ExportsSpec {
        exports: ExportsOfExportsSpec::Names(vec![ExportNameOrSpec::String(mode.name)]),
        dependencies: Some(vec![
          *mg
            .module_identifier_by_dependency_id(self.id())
            .expect("should have module id"),
        ]),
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
                  from: from.cloned(),
                  export: Some(rspack_core::Nullable::Value(item.ids)),
                  hidden: Some(item.hidden),
                  ..Default::default()
                })
              })
              .collect::<Vec<_>>(),
          ),
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
          ..Default::default()
        })
      }
      ExportMode::DynamicReexport(mode) => {
        let from = mg.connection_by_dependency_id(self.id());
        Some(ExportsSpec {
          exports: ExportsOfExportsSpec::UnknownExports,
          from: from.cloned(),
          can_mangle: Some(false),
          hide_export: mode.hidden.clone(),
          exclude_exports: {
            let mut exclude_exports = mode.ignored;
            if let Some(hidden) = mode.hidden {
              exclude_exports.extend(hidden);
            }
            Some(exclude_exports)
          },
          dependencies: Some(vec![*from.expect("should have module").module_identifier()]),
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
    runtime: Option<&RuntimeSpec>,
  ) -> Vec<ReferencedExport> {
    let mode = self.get_mode(
      module_graph,
      runtime,
      module_graph_cache,
      exports_info_artifact,
    );
    match mode {
      ExportMode::Missing
      | ExportMode::LazyMake
      | ExportMode::Unused(_)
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
    } else if let Some(id) = self.ids.first() {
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

fn determine_export_assignments(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  parent: ModuleIdentifier,
  dependencies: &[DependencyId],
) -> StarExportAssignments {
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

  let mut assignments = IndexAtomMap::with_capacity(estimated_capacity);
  let mut dependency_indices = Vec::with_capacity(dependencies.len());
  let mut duplicates: HashMap<&Atom, SmallVec<[usize; 2]>> = HashMap::default();

  for (index, dependency) in dependencies.iter().enumerate() {
    if let Some(module) = module_graph.module_identifier_by_dependency_id(dependency)
      && *module != parent
    {
      let exports_info = exports_info_artifact.get_exports_info_data(module);
      for export_info in exports_info.exports().values() {
        let name = export_info.name().expect("export name is empty");
        if name == "default" || !matches!(export_info.provided(), Some(ExportProvided::Provided)) {
          continue;
        }
        assignments
          .entry(name.clone())
          .and_modify(|&mut first| {
            duplicates
              .entry(name)
              .or_insert_with(|| smallvec![first])
              .push(index);
          })
          .or_insert(index);
      }
    }
    dependency_indices.push(assignments.len());
  }

  // Avoid walking the same acyclic barrel once per duplicate name.
  if duplicates.is_empty() || !has_reexport_path(module_graph, parent, dependencies, None) {
    return Arc::new((assignments, dependency_indices));
  }
  // Index each barrel's named re-exports once across all duplicate names.
  let mut named_reexports = IdentifierMap::default();
  for (name, providers) in duplicates {
    if let Some(provider) = resolve_cyclic_star_export(
      module_graph,
      exports_info_artifact,
      parent,
      name,
      dependencies,
      &providers,
      &mut named_reexports,
    ) {
      assignments.insert(name.clone(), provider);
    }
  }
  Arc::new((assignments, dependency_indices))
}

fn has_reexport_path(
  module_graph: &ModuleGraph,
  destination: ModuleIdentifier,
  dependencies: &[DependencyId],
  star_name: Option<&Atom>,
) -> bool {
  let mut stack = dependencies.to_vec();
  let mut visited = SsoHashSet::new();
  while let Some(dep) = stack.pop() {
    let Some(module) = module_graph.get_module_by_dependency_id(&dep) else {
      continue;
    };
    if module.identifier() == destination {
      return true;
    }
    if !visited.insert(module.identifier()) {
      continue;
    }
    if let Some(name) = star_name {
      let info = module.build_info();
      if !info.esm_named_exports.contains(name) {
        stack.extend_from_slice(&info.all_star_exports);
      }
    } else {
      stack.extend(module.get_dependencies().iter().filter_map(|dep| {
        dep
          .downcast_ref::<ESMExportImportedSpecifierDependency>()
          .map(|dep| dep.id)
      }));
    }
  }
  false
}

/// Traverse declared re-exports independently of the targets being computed.
/// Keep a working first-choice chain even if a later star points back to us.
/// When the chain cycles, prefer a shortest path out, in declaration order.
fn resolve_cyclic_star_export<'a>(
  module_graph: &'a ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  parent: ModuleIdentifier,
  name: &Atom,
  dependencies: &[DependencyId],
  providers: &[usize],
  named_reexports: &mut IdentifierMap<HashMap<&'a Atom, &'a ESMExportImportedSpecifierDependency>>,
) -> Option<usize> {
  #[derive(Clone, Copy, PartialEq, Eq, Hash)]
  enum Path {
    Preferred,
    Alternate,
    Ambiguous,
  }

  let mut queue = VecDeque::with_capacity(providers.len());
  for &index in providers {
    let path = if index == providers[0] {
      Path::Preferred
    } else {
      Path::Alternate
    };
    queue.push_back((index, dependencies[index], name, path));
  }

  let mut visited = SsoHashSet::new();
  let mut cyclic = false;
  let mut nearest = None;
  let mut fallback = None;
  while let Some((provider, dep, current_name, path)) = queue.pop_front() {
    let Some(module) = module_graph.get_module_by_dependency_id(&dep) else {
      continue;
    };
    let id = module.identifier();
    let first = provider == providers[0];
    if id == parent && current_name == name {
      cyclic |= first;
      continue;
    }
    // A sibling reaching a node sooner must not mask the preferred path or
    // a back edge from the first branch. Each group visits each name once.
    if (nearest.is_some() && !first) || !visited.insert((id, current_name, first, path)) {
      continue;
    }
    let info = module.build_info();
    if info.esm_named_exports.contains(current_name) {
      // An explicit re-export can point to an opaque external or CommonJS
      // module. Its binding is valid even without static export information.
      if !exports_info_artifact
        .get_exports_info_data(&id)
        .get_read_only_export_info(current_name)
        .terminal_binding()
        && let Some(reexport) = named_reexports
          .entry(id)
          .or_insert_with(|| {
            module
              .get_dependencies()
              .iter()
              .filter_map(|dep| {
                let dep = dep.downcast_ref::<ESMExportImportedSpecifierDependency>()?;
                Some((dep.name.as_ref()?, dep))
              })
              .collect()
          })
          .get(current_name)
        && let [imported] = reexport.get_ids(module_graph)
      {
        queue.push_back((provider, reexport.id, imported, path));
        continue;
      }
    } else if current_name != "default" && !info.all_star_exports.is_empty() {
      let mut dynamic_stars = SmallVec::<[DependencyId; 1]>::new();
      let mut has_provider = false;
      for &star in &info.all_star_exports {
        let Some(target) = module_graph.get_module_by_dependency_id(&star) else {
          continue;
        };
        let target_id = target.identifier();
        if target_id == id {
          continue;
        }
        let back_to_parent = target_id == parent && current_name == name;
        if !back_to_parent && !target.build_info().esm_named_exports.contains(current_name) {
          let provided = exports_info_artifact
            .get_exports_info_data(&target_id)
            .get_read_only_export_info(current_name)
            .provided();
          if !matches!(provided, Some(ExportProvided::Provided)) {
            if matches!(provided, Some(ExportProvided::Unknown)) {
              dynamic_stars.push(star);
            }
            continue;
          }
        }
        let next = if has_provider && path == Path::Preferred {
          Path::Alternate
        } else {
          path
        };
        queue.push_back((provider, star, current_name, next));
        has_provider = true;
      }
      // Even a dynamic star can forward through more barrels and back to us.
      // Count each hop, and only follow these stars when no known one owns the name.
      if !has_provider {
        // With multiple unknown sources, any one of them could be unrelated.
        // Follow all of them for cycles, but prefer an unambiguous exit.
        let next = if dynamic_stars.len() > 1 {
          Path::Ambiguous
        } else {
          path
        };
        for star in dynamic_stars {
          queue.push_back((provider, star, current_name, next));
        }
      }
      continue;
    }
    if path == Path::Ambiguous {
      fallback.get_or_insert(provider);
      continue;
    }
    if path == Path::Preferred || (first && nearest.is_none()) {
      return None;
    }
    nearest.get_or_insert(provider);
  }
  if cyclic { nearest.or(fallback) } else { None }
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
      ExportMode::LazyMake | ExportMode::Unused(_) | ExportMode::EmptyStar(_)
    ) {
      esm_import_dependency_apply(
        dep,
        dep.source_order,
        dep.phase,
        None,
        code_generatable_context,
      );
      dep.add_export_fragments(code_generatable_context, mode);
    }
  }
}

fn render_used_name(used: Option<&UsedName>) -> Atom {
  match used {
    None => "/* unused export */ undefined".into(),
    Some(UsedName::Normal(value_key)) if value_key.len() == 1 => value_key[0].clone(),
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
    _side_effects_state_artifact: &SideEffectsStateArtifact,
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
    let used = !matches!(mode, ExportMode::Unused(_) | ExportMode::EmptyStar(_));
    ConnectionState::Active(
      used
        && connection_active_inline_value_for_esm_export_imported_specifier(
          dependency,
          &mode,
          connection,
          runtime,
          module_graph,
          exports_info_artifact,
        ),
    )
  }
}
