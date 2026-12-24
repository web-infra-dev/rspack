use std::cell::OnceCell;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsyncModulesArtifact, BuildMetaExportsType, Compilation, CompilationFinishModules, DependencyId,
  EvaluatedInlinableValue, ExportInfo, ExportInfoData, ExportNameOrSpec, ExportProvided,
  ExportsInfo, ExportsInfoArtifact, ExportsInfoData, ExportsOfExportsSpec, ExportsSpec,
  GetTargetResult, Logger, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection,
  ModuleIdentifier, Nullable, Plugin, SideEffectsStateArtifact, get_target,
  incremental::{self, IncrementalPasses},
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};

use crate::{Atom, dependency::ESMExportImportedSpecifierDependency};

struct FlagDependencyExportsState<'a> {
  mg: &'a ModuleGraph,
  mg_cache: &'a ModuleGraphCacheArtifact,
  exports_info_artifact: &'a mut ExportsInfoArtifact,
}

impl<'a> FlagDependencyExportsState<'a> {
  pub fn new(
    mg: &'a ModuleGraph,
    mg_cache: &'a ModuleGraphCacheArtifact,
    exports_info_artifact: &'a mut ExportsInfoArtifact,
  ) -> Self {
    Self {
      mg,
      mg_cache,
      exports_info_artifact,
    }
  }

  pub fn apply(&mut self, modules: IdentifierSet) {
    // initialize the exports info data and their provided info for all modules
    for module_id in &modules {
      let exports_type_unset = self
        .mg
        .module_by_identifier(module_id)
        .expect("should have module")
        .build_meta()
        .exports_type()
        == BuildMetaExportsType::Unset;
      let exports_info = self
        .exports_info_artifact
        .get_exports_info_data_mut(module_id);
      // Reset exports provide info back to initial
      exports_info.reset_provide_info();
      if exports_type_unset
        && !matches!(
          exports_info.other_exports_info().provided(),
          Some(ExportProvided::Unknown)
        )
      {
        exports_info.set_has_provide_info();
        exports_info.set_unknown_exports_provided(false, None, None, None, None);
        continue;
      }

      exports_info.set_has_provide_info();
    }

    // collect the exports specs from all modules and their dependencies
    // and then merge the exports specs to exports info data
    // and collect the dependencies which will be used to backtrack when target exports info is changed
    let mut batch = modules;
    let mut dependencies: IdentifierMap<IdentifierSet> =
      IdentifierMap::with_capacity_and_hasher(batch.len(), Default::default());
    while !batch.is_empty() {
      let modules = std::mem::take(&mut batch);

      // collect the exports specs from modules by calling `dependency.get_exports`
      let mut module_exports_specs = modules
        .into_par_iter()
        .map(|module_id| {
          let exports_specs = collect_module_exports_specs(
            &module_id,
            self.mg,
            self.mg_cache,
            self.exports_info_artifact,
          )
          .unwrap_or_default();
          (module_id, exports_specs)
        })
        .collect::<Vec<_>>();

      let mut changed_modules =
        IdentifierSet::with_capacity_and_hasher(module_exports_specs.len(), Default::default());

      // partition the exports specs into two parts:
      // 1. if the exports info data do not have `redirect_to` and exports specs do not have nested `exports`,
      // then the merging only affect the exports info data itself and can be done parallelly
      // 2. if the exports info data have `redirect_to` or exports specs have nested `exports`,
      // then the merging will affect the redirected exports info data or create a new exports info data
      // and this merging can not be done parallelly
      //
      // There are two cases that the `redirect_to` or nested `exports` exist:
      // 1. exports from json dependency which has nested json object data
      // 2. exports from an esm reexport and the target is a commonjs module which should create a interop `default` export
      let has_nested_specs = module_exports_specs
        .extract_if(.., |(_, (_, has_nested_exports))| *has_nested_exports)
        .collect::<Vec<_>>();

      // parallelize the merging of exports specs to exports info data
      let non_nested_tasks = module_exports_specs
        .into_par_iter()
        .map(|(module_id, (exports_specs, _))| {
          let mut changed = false;
          let mut exports_info = self
            .exports_info_artifact
            .get_exports_info_data(&module_id)
            .clone();
          let mut dependencies = Vec::with_capacity(exports_specs.len());
          for (dep_id, exports_spec) in exports_specs {
            changed |= process_exports_spec_without_nested(
              self.mg,
              self.exports_info_artifact,
              &module_id,
              dep_id,
              &exports_spec,
              &mut exports_info,
              &mut dependencies,
            );
          }
          (module_id, changed, dependencies, exports_info)
        })
        .collect::<Vec<_>>();

      // handle collected side effects and apply the merged exports info data to module graph
      for (module_id, changed, changed_dependencies, exports_info) in non_nested_tasks {
        if changed {
          changed_modules.insert(module_id);
        }
        for (module_id, dep_id) in changed_dependencies {
          dependencies.entry(module_id).or_default().insert(dep_id);
        }
        self
          .exports_info_artifact
          .set_exports_info_by_id(exports_info.id(), exports_info);
      }

      // serializing the merging of exports specs to nested exports info data
      for (module_id, (exports_specs, _)) in has_nested_specs {
        let mut changed = false;
        for (dep_id, exports_spec) in exports_specs {
          let (is_changed, changed_dependencies) = process_exports_spec(
            self.mg,
            self.exports_info_artifact,
            &module_id,
            dep_id,
            &exports_spec,
          );
          changed |= is_changed;
          for (module_id, dep_id) in changed_dependencies {
            dependencies.entry(module_id).or_default().insert(dep_id);
          }
        }
        if changed {
          changed_modules.insert(module_id);
        }
      }

      // collect the dependencies which will be used to backtrack when target exports info is changed
      batch.extend(changed_modules.into_iter().flat_map(|m| {
        dependencies
          .get(&m)
          .into_iter()
          .flat_map(|d| d.iter())
          .copied()
      }));
    }
  }
}

/// Used for reducing nums of params
#[derive(Debug, Clone)]
pub struct DefaultExportInfo<'a> {
  can_mangle: Option<bool>,
  terminal_binding: bool,
  from: Option<&'a ModuleGraphConnection>,
  priority: Option<u8>,
}

#[plugin]
#[derive(Debug, Default)]
pub struct FlagDependencyExportsPlugin;

pub static FLAG_DEPENDENCY_EXPORTS_STAGE: i32 = 0;

#[plugin_hook(CompilationFinishModules for FlagDependencyExportsPlugin, stage = FLAG_DEPENDENCY_EXPORTS_STAGE)]
async fn finish_modules(
  &self,
  compilation: &Compilation,
  _async_modules_artifact: &mut AsyncModulesArtifact,
  exports_info_artifact: &mut ExportsInfoArtifact,
  _side_effects_state_artifact: &mut SideEffectsStateArtifact,
) -> Result<()> {
  let module_graph = compilation.get_module_graph();
  let modules: IdentifierSet = if let Some(mutations) = compilation
    .incremental
    .mutations_read(IncrementalPasses::FINISH_MODULES)
  {
    let modules = mutations.get_affected_modules_with_module_graph(module_graph);
    tracing::debug!(target: incremental::TRACING_TARGET, passes = %IncrementalPasses::FINISH_MODULES, %mutations, ?modules);
    let logger = compilation.get_logger("rspack.incremental.finishModules");
    logger.log(format!(
      "{} modules are affected, {} in total",
      modules.len(),
      module_graph.modules_len()
    ));
    modules
  } else {
    module_graph.modules_keys().copied().collect()
  };
  let module_graph_cache = compilation.module_graph_cache_artifact.clone();

  FlagDependencyExportsState::new(module_graph, &module_graph_cache, exports_info_artifact)
    .apply(modules);

  Ok(())
}

impl Plugin for FlagDependencyExportsPlugin {
  fn name(&self) -> &'static str {
    "FlagDependencyExportsPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .finish_modules
      .tap(finish_modules::new(self));
    Ok(())
  }
}

/**
 * Collect all exports specs from a module and its dependencies
 * by calling `dependency.get_exports` for each dependency.
 */
fn collect_module_exports_specs(
  module_id: &ModuleIdentifier,
  mg: &ModuleGraph,
  mg_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<(Vec<(DependencyId, ExportsSpec)>, bool)> {
  let mgm = mg.module_graph_module_by_identifier(module_id)?;
  let all_dependencies = mgm.all_dependencies();

  // The first star has no preceding stars, so a module needs at least three
  // stars to query the same assignment table more than once.
  let mut capacity = all_dependencies.len();
  let mut share_star_assignments = false;
  if all_dependencies.len() > 2
    && let Some(module) = mg.module_by_identifier(module_id)
  {
    let info = module.build_info();
    let stars = info.all_star_exports.len();
    share_star_assignments = stars > 2;
    // Default export expressions aren't counted in esm_named_exports. Reserve at least
    // one slot for default-only modules and let the vector grow for mixed exports.
    let esm_exports = info.esm_named_exports.len() + stars;
    if module.build_meta().esm() {
      capacity = capacity.min(esm_exports.max(1));
    }
  }
  let star_assignments = OnceCell::new();
  let mut has_nested_exports = false;
  let mut res = Vec::with_capacity(capacity);
  for id in all_dependencies.iter().copied() {
    let dependency = mg.dependency_by_id(&id);
    let exports_spec = if share_star_assignments
      && let Some(star) = dependency.downcast_ref::<ESMExportImportedSpecifierDependency>()
      && star.name.is_none()
    {
      star.get_exports_with_star_assignments(mg, mg_cache, exports_info_artifact, &star_assignments)
    } else {
      dependency.get_exports(mg, mg_cache, exports_info_artifact)
    };
    let Some(exports_spec) = exports_spec else {
      continue;
    };
    has_nested_exports |= exports_spec.has_nested_exports();
    res.push((id, exports_spec));
  }
  Some((res, has_nested_exports))
}

/// Merge exports specs to exports info data
/// and also collect the dependencies
/// which will be used to backtrack when target exports info is changed
pub fn process_exports_spec(
  mg: &ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  dep_id: DependencyId,
  export_desc: &ExportsSpec,
) -> (bool, Vec<(ModuleIdentifier, ModuleIdentifier)>) {
  let mut changed = false;
  let mut dependencies = vec![];
  let exports = &export_desc.exports;
  let global_can_mangle = &export_desc.can_mangle;
  let global_from = export_desc.from.as_ref();
  let global_priority = &export_desc.priority;
  let global_terminal_binding = export_desc.terminal_binding.unwrap_or(false);
  let export_dependencies = &export_desc.dependencies;
  if let Some(hide_export) = &export_desc.hide_export {
    let exports_info = exports_info_artifact.get_exports_info_data_mut(module_id);
    for name in hide_export.iter() {
      exports_info.ensure_export_info(name);
    }
    for name in hide_export.iter() {
      exports_info
        .named_exports_mut(name)
        .expect("should have named export")
        .unset_target(&dep_id);
    }
  }
  match exports {
    ExportsOfExportsSpec::UnknownExports => {
      changed |= exports_info_artifact
        .get_exports_info_data_mut(module_id)
        .set_unknown_exports_provided(
          global_can_mangle.unwrap_or_default(),
          export_desc.exclude_exports.as_ref(),
          global_from.map(|_| dep_id),
          global_from.map(|_| dep_id),
          *global_priority,
        );
    }
    ExportsOfExportsSpec::NoExports => {}
    ExportsOfExportsSpec::Names(ele) => {
      let (merge_changed, merge_dependencies) = merge_exports(
        mg,
        exports_info_artifact,
        module_id,
        exports_info_artifact.get_exports_info(module_id),
        ele,
        DefaultExportInfo {
          can_mangle: *global_can_mangle,
          terminal_binding: global_terminal_binding,
          from: global_from,
          priority: *global_priority,
        },
        dep_id,
      );
      changed |= merge_changed;
      dependencies.extend(merge_dependencies);
    }
    ExportsOfExportsSpec::Single {
      name,
      inlinable,
      this_free,
    } => {
      let global_export_info = DefaultExportInfo {
        can_mangle: *global_can_mangle,
        terminal_binding: global_terminal_binding,
        from: global_from,
        priority: *global_priority,
      };
      let parsed =
        ParsedExportSpec::single(name, inlinable.as_ref(), *this_free, &global_export_info);
      changed |= merge_export(
        mg,
        exports_info_artifact,
        module_id,
        exports_info_artifact.get_exports_info(module_id),
        parsed,
        &global_export_info,
        dep_id,
        &mut dependencies,
      );
    }
  }

  if let Some(export_dependencies) = export_dependencies {
    for export_dep in export_dependencies {
      dependencies.push((*export_dep, *module_id));
    }
  }

  (changed, dependencies)
}

/// Merge exports specs to exports info data
/// and also collect the dependencies
/// which will be used to backtrack when target exports info is changed
/// This method is used for the case that the exports info data will not be nested modified
/// that means this exports info can be modified parallelly
fn process_exports_spec_without_nested(
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  dep_id: DependencyId,
  export_desc: &ExportsSpec,
  exports_info: &mut ExportsInfoData,
  dependencies: &mut Vec<(ModuleIdentifier, ModuleIdentifier)>,
) -> bool {
  let mut changed = false;

  let exports = &export_desc.exports;
  let global_can_mangle = &export_desc.can_mangle;
  let global_from = export_desc.from.as_ref();
  let global_priority = &export_desc.priority;
  let global_terminal_binding = export_desc.terminal_binding.unwrap_or(false);
  let export_dependencies = &export_desc.dependencies;
  if let Some(hide_export) = &export_desc.hide_export {
    for name in hide_export.iter() {
      exports_info
        .ensure_owned_export_info(name)
        .unset_target(&dep_id);
    }
  }
  match exports {
    ExportsOfExportsSpec::UnknownExports => {
      changed |= exports_info.set_unknown_exports_provided(
        global_can_mangle.unwrap_or_default(),
        export_desc.exclude_exports.as_ref(),
        global_from.map(|_| dep_id),
        global_from.map(|_| dep_id),
        *global_priority,
      );
    }
    ExportsOfExportsSpec::NoExports => {}
    ExportsOfExportsSpec::Names(ele) => {
      changed |= merge_exports_without_nested(
        mg,
        exports_info_artifact,
        module_id,
        exports_info,
        ele,
        DefaultExportInfo {
          can_mangle: *global_can_mangle,
          terminal_binding: global_terminal_binding,
          from: global_from,
          priority: *global_priority,
        },
        dep_id,
        dependencies,
      );
    }
    ExportsOfExportsSpec::Single {
      name,
      inlinable,
      this_free,
    } => {
      let global_export_info = DefaultExportInfo {
        can_mangle: *global_can_mangle,
        terminal_binding: global_terminal_binding,
        from: global_from,
        priority: *global_priority,
      };
      let parsed =
        ParsedExportSpec::single(name, inlinable.as_ref(), *this_free, &global_export_info);
      changed |= merge_export_without_nested(
        mg,
        exports_info_artifact,
        module_id,
        exports_info,
        parsed,
        dep_id,
        dependencies,
      );
    }
  }

  if let Some(export_dependencies) = export_dependencies {
    for export_dep in export_dependencies {
      dependencies.push((*export_dep, *module_id));
    }
  }

  changed
}

struct ParsedExportSpec<'a> {
  name: &'a Atom,
  can_mangle: Option<bool>,
  terminal_binding: bool,
  exports: Option<&'a Vec<ExportNameOrSpec>>,
  from: Option<&'a ModuleGraphConnection>,
  from_export: Option<&'a Nullable<Vec<Atom>>>,
  priority: Option<u8>,
  hidden: bool,
  inlinable: Option<&'a EvaluatedInlinableValue>,
  default_points_to_self: bool,
  this_free: bool,
}

impl<'a> ParsedExportSpec<'a> {
  pub fn new(
    export_name_or_spec: &'a ExportNameOrSpec,
    global_export_info: &'a DefaultExportInfo,
  ) -> Self {
    match export_name_or_spec {
      ExportNameOrSpec::String(name) => Self {
        name,
        can_mangle: global_export_info.can_mangle,
        terminal_binding: global_export_info.terminal_binding,
        exports: None,
        from: global_export_info.from,
        from_export: None,
        priority: global_export_info.priority,
        hidden: false,
        inlinable: None,
        default_points_to_self: false,
        this_free: false,
      },
      ExportNameOrSpec::ExportSpec(spec) => Self {
        name: &spec.name,
        can_mangle: spec.can_mangle.or(global_export_info.can_mangle),
        terminal_binding: spec
          .terminal_binding
          .unwrap_or(global_export_info.terminal_binding),
        exports: spec.exports.as_ref(),
        from: spec.from.as_ref().or(global_export_info.from),
        from_export: spec.export.as_ref(),
        priority: spec.priority.or(global_export_info.priority),
        hidden: spec.hidden.unwrap_or(false),
        inlinable: spec.inlinable.as_ref(),
        default_points_to_self: spec.default_points_to_self.unwrap_or(false),
        this_free: spec.this_free.unwrap_or(false),
      },
    }
  }

  pub fn single(
    name: &'a Atom,
    inlinable: Option<&'a EvaluatedInlinableValue>,
    this_free: bool,
    global_export_info: &DefaultExportInfo<'a>,
  ) -> Self {
    Self {
      name,
      can_mangle: global_export_info.can_mangle,
      terminal_binding: global_export_info.terminal_binding,
      exports: None,
      from: global_export_info.from,
      from_export: None,
      priority: global_export_info.priority,
      hidden: false,
      inlinable,
      default_points_to_self: false,
      this_free,
    }
  }
}

/// Do merging of exports info and create export infos from export specs
///
/// This method is used for the case that the exports info data will not be nested modified
/// that means this exports info can be modified parallelly
#[allow(clippy::too_many_arguments)]
fn merge_exports_without_nested(
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  exports_info: &mut ExportsInfoData,
  exports: &[ExportNameOrSpec],
  global_export_info: DefaultExportInfo,
  dep_id: DependencyId,
  dependencies: &mut Vec<(ModuleIdentifier, ModuleIdentifier)>,
) -> bool {
  let mut changed = false;
  for export_name_or_spec in exports {
    let parsed = ParsedExportSpec::new(export_name_or_spec, &global_export_info);
    changed |= merge_export_without_nested(
      mg,
      exports_info_artifact,
      module_id,
      exports_info,
      parsed,
      dep_id,
      dependencies,
    );
  }
  changed
}

fn merge_export_without_nested(
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  exports_info: &mut ExportsInfoData,
  ParsedExportSpec {
    name,
    can_mangle,
    terminal_binding,
    from,
    from_export,
    priority,
    hidden,
    inlinable,
    default_points_to_self,
    this_free,
    ..
  }: ParsedExportSpec<'_>,
  dep_id: DependencyId,
  dependencies: &mut Vec<(ModuleIdentifier, ModuleIdentifier)>,
) -> bool {
  let mut changed = false;
  let export_info = exports_info.ensure_owned_export_info(name);
  changed |= set_export_base_info(
    export_info,
    can_mangle,
    terminal_binding,
    inlinable,
    default_points_to_self,
    this_free,
  );

  changed |= set_export_target(
    export_info,
    from,
    from_export,
    priority,
    hidden,
    dep_id,
    name,
  );

  let (target_exports_info, target_module) =
    find_target_exports_info(mg, exports_info_artifact, export_info);
  if let Some(target_module) = target_module {
    dependencies.push((target_module, *module_id));
  }

  if export_info.exports_info() != target_exports_info {
    export_info.set_exports_info(target_exports_info);
    changed = true;
  }
  changed
}

/// Do merging of exports info and create export infos from export specs
/// This method is used for the case that the exports info data will be nested modified
/// that means this exports info can not be modified parallelly
pub fn merge_exports(
  mg: &ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  exports_info: ExportsInfo,
  exports: &[ExportNameOrSpec],
  global_export_info: DefaultExportInfo,
  dep_id: DependencyId,
) -> (bool, Vec<(ModuleIdentifier, ModuleIdentifier)>) {
  let mut changed = false;
  let mut dependencies = vec![];
  for export_name_or_spec in exports {
    let parsed = ParsedExportSpec::new(export_name_or_spec, &global_export_info);
    changed |= merge_export(
      mg,
      exports_info_artifact,
      module_id,
      exports_info,
      parsed,
      &global_export_info,
      dep_id,
      &mut dependencies,
    );
  }
  (changed, dependencies)
}

#[allow(clippy::too_many_arguments)]
fn merge_export(
  mg: &ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  exports_info: ExportsInfo,
  ParsedExportSpec {
    name,
    can_mangle,
    terminal_binding,
    exports,
    from,
    from_export,
    priority,
    hidden,
    inlinable,
    default_points_to_self,
    this_free,
  }: ParsedExportSpec<'_>,
  global_export_info: &DefaultExportInfo,
  dep_id: DependencyId,
  dependencies: &mut Vec<(ModuleIdentifier, ModuleIdentifier)>,
) -> bool {
  let mut changed = false;
  let export_info = exports_info
    .as_data_mut(exports_info_artifact)
    .ensure_export_info(name);
  changed |= set_export_base_info(
    export_info.as_data_mut(exports_info_artifact),
    can_mangle,
    terminal_binding,
    inlinable,
    default_points_to_self,
    this_free,
  );

  if let Some(exports) = exports {
    let (merge_changed, merge_dependencies) = merge_nested_exports(
      mg,
      exports_info_artifact,
      module_id,
      export_info.clone(),
      exports,
      global_export_info.clone(),
      dep_id,
    );
    changed |= merge_changed;
    dependencies.extend(merge_dependencies);
  }

  changed |= set_export_target(
    export_info.as_data_mut(exports_info_artifact),
    from,
    from_export,
    priority,
    hidden,
    dep_id,
    name,
  );

  let (target_exports_info, target_module) = find_target_exports_info(
    mg,
    exports_info_artifact,
    export_info.as_data(exports_info_artifact),
  );
  if let Some(target_module) = target_module {
    dependencies.push((target_module, *module_id));
  }

  let export_info_data = export_info.as_data_mut(exports_info_artifact);
  if export_info_data.exports_info_owned()
    && export_info_data.exports_info() != target_exports_info
    && let Some(target_exports_info) = target_exports_info
  {
    export_info_data.set_exports_info(Some(target_exports_info));
    changed = true;
  }
  changed
}

fn set_export_base_info(
  export_info: &mut ExportInfoData,
  can_mangle: Option<bool>,
  terminal_binding: bool,
  inlinable: Option<&EvaluatedInlinableValue>,
  default_points_to_self: bool,
  this_free: bool,
) -> bool {
  let mut changed = false;
  if let Some(provided) = export_info.provided()
    && matches!(
      provided,
      ExportProvided::NotProvided | ExportProvided::Unknown
    )
  {
    export_info.set_provided(Some(ExportProvided::Provided));
    changed = true;
  }

  if Some(false) != export_info.can_mangle_provide() && can_mangle == Some(false) {
    export_info.set_can_mangle_provide(Some(false));
    changed = true;
  }

  if let Some(inlined) = inlinable
    && export_info.can_inline_provide().is_none()
  {
    export_info.set_can_inline_provide(Some(inlined.clone()));
    changed = true;
  }

  if terminal_binding && !export_info.terminal_binding() {
    export_info.set_terminal_binding(true);
    changed = true;
  }

  if default_points_to_self && !export_info.default_points_to_self() {
    export_info.set_default_points_to_self(true);
    changed = true;
  }

  if this_free && !export_info.this_free() {
    export_info.set_this_free(true);
    changed = true;
  }
  changed
}

fn merge_nested_exports(
  mg: &ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  export_info: ExportInfo,
  exports: &[ExportNameOrSpec],
  global_export_info: DefaultExportInfo,
  dep_id: DependencyId,
) -> (bool, Vec<(ModuleIdentifier, ModuleIdentifier)>) {
  let mut changed = false;
  let mut dependencies = vec![];
  let nested_exports_info = if export_info
    .as_data(exports_info_artifact)
    .exports_info_owned()
  {
    export_info
      .as_data(exports_info_artifact)
      .exports_info()
      .expect("should have exports_info when exports_info is true")
  } else {
    let export_info = export_info.as_data_mut(exports_info_artifact);
    let new_exports_info = ExportsInfoData::default();
    let new_exports_info_id = new_exports_info.id();
    export_info.set_exports_info(Some(new_exports_info_id));
    export_info.set_exports_info_owned(true);
    exports_info_artifact.set_exports_info_by_id(new_exports_info_id, new_exports_info);

    new_exports_info_id
      .as_data_mut(exports_info_artifact)
      .set_has_provide_info();
    new_exports_info_id
  };

  let (merge_changed, merge_dependencies) = merge_exports(
    mg,
    exports_info_artifact,
    module_id,
    nested_exports_info,
    exports,
    global_export_info.clone(),
    dep_id,
  );
  changed |= merge_changed;
  dependencies.extend(merge_dependencies);

  (changed, dependencies)
}

fn set_export_target(
  export_info: &mut ExportInfoData,
  from: Option<&ModuleGraphConnection>,
  from_export: Option<&Nullable<Vec<Atom>>>,
  priority: Option<u8>,
  hidden: bool,
  dep_id: DependencyId,
  name: &Atom,
) -> bool {
  let mut changed = false;
  // shadowing the previous `export_info_mut` to reduce the mut borrow life time,
  // because `create_nested_exports_info` needs `&mut ModuleGraph`
  if let Some(from) = from {
    changed |= if hidden {
      export_info.unset_target(&dep_id)
    } else {
      let export_name = match from_export {
        Some(Nullable::Null) => None,
        Some(Nullable::Value(path)) => Some(path.as_slice()),
        None => Some(std::slice::from_ref(name)),
      };
      export_info.set_target(
        Some(dep_id),
        Some(from.dependency_id),
        export_name,
        priority,
      )
    }
  }
  changed
}

fn find_target_exports_info(
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  export_info: &ExportInfoData,
) -> (Option<ExportsInfo>, Option<ModuleIdentifier>) {
  // Recalculate target exportsInfo
  let target = get_target(export_info, mg, exports_info_artifact, &|_| true);

  let mut target_exports_info = None;
  let mut target_module = None;
  if let Some(GetTargetResult::Target(target)) = target {
    let target_module_exports_info = exports_info_artifact.get_exports_info_data(&target.module);
    target_exports_info = target_module_exports_info
      .get_nested_exports_info(exports_info_artifact, target.export.as_deref())
      .map(|data| data.id());
    target_module = Some(target.module);
  }

  (target_exports_info, target_module)
}
