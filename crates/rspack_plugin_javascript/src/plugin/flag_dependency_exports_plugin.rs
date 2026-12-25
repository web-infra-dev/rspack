use std::cell::OnceCell;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  AsyncModulesArtifact, BuildMetaExportsType, Compilation, CompilationFinishModules, DependencyId,
  EvaluatedInlinableValue, ExportInfo, ExportInfoData, ExportNameOrSpec, ExportProvided,
  ExportsInfo, ExportsInfoArtifact, ExportsInfoData, ExportsOfExportsSpec, ExportsSpec, Logger,
  ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier, Nullable, Plugin,
  SideEffectsStateArtifact, get_target_exports_info,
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
      exports_info.set_has_provide_info();
      if exports_type_unset {
        exports_info.set_unknown_exports_provided(false, None, None, None, None);
      }
    }

    let mut batch = modules;
    let mut dependents: IdentifierMap<IdentifierSet> = IdentifierMap::default();
    while !batch.is_empty() {
      let modules = std::mem::take(&mut batch);
      let batch_len = modules.len();

      // Collection and non-nested merges both read the same snapshot. Keep the
      // writes local until every worker has finished reading this round.
      let mut updates = modules
        .into_par_iter()
        .fold(
          || (Vec::new(), ExportUpdates::default()),
          |(mut specs, mut updates), module_id| {
            self.process_module(module_id, &mut specs, &mut updates);
            (specs, updates)
          },
        )
        .map(|(_, updates)| updates)
        .collect::<Vec<_>>();

      // Only build a worklist if a module can depend on another module.
      // Nested merges can still discover dependencies below.
      let track_changes = !dependents.is_empty()
        || updates
          .iter()
          .any(|u| !u.dependencies.is_empty() || !u.nested.is_empty());
      let mut changed_modules = IdentifierSet::with_capacity_and_hasher(
        if track_changes { batch_len } else { 0 },
        Default::default(),
      );
      for update in &mut updates {
        for (module_id, changed, exports_info) in update.merged.drain(..) {
          if track_changes && changed {
            changed_modules.insert(module_id);
          }
          self
            .exports_info_artifact
            .set_exports_info_by_id(exports_info.id(), exports_info);
        }
        for (target, dependent) in update.dependencies.drain(..) {
          dependents.entry(target).or_default().insert(dependent);
        }
      }

      // Nested merges can create or modify other exports info. They must see
      // all non-nested writes and run in the original module order.
      for (module_id, specs) in updates.into_iter().flat_map(|update| update.nested) {
        let mut changed = false;
        for (dep_id, spec) in specs {
          let (is_changed, dependencies) = process_exports_spec(
            self.mg,
            self.exports_info_artifact,
            &module_id,
            dep_id,
            &spec,
          );
          changed |= is_changed;
          for (target, dependent) in dependencies {
            dependents.entry(target).or_default().insert(dependent);
          }
        }
        if changed {
          changed_modules.insert(module_id);
        }
      }

      // Edges discovered in this round also need to observe this round's changes.
      batch.extend(changed_modules.into_iter().flat_map(|m| {
        dependents
          .get(&m)
          .into_iter()
          .flat_map(|d| d.iter())
          .copied()
      }));
    }
  }

  fn process_module(
    &self,
    module_id: ModuleIdentifier,
    specs: &mut Vec<DependencyExportsSpec>,
    updates: &mut ExportUpdates,
  ) {
    let has_nested = collect_module_exports_specs(
      &module_id,
      self.mg,
      self.mg_cache,
      self.exports_info_artifact,
      specs,
    );
    if specs.is_empty() {
      return;
    }
    if has_nested {
      // A previous module may have left a much larger scratch buffer.
      let nested_specs = std::mem::take(specs).into_boxed_slice();
      updates.nested.push((module_id, nested_specs));
      return;
    }

    let mut exports_info = self
      .exports_info_artifact
      .get_exports_info_data(&module_id)
      .clone();
    let mut changed = false;
    for (dep_id, spec) in specs.drain(..) {
      changed |= process_exports_spec_without_nested(
        self.mg,
        self.exports_info_artifact,
        &module_id,
        dep_id,
        &spec,
        &mut exports_info,
        &mut updates.dependencies,
      );
    }
    updates.merged.push((module_id, changed, exports_info));
  }
}

type DependencyExportsSpec = (DependencyId, ExportsSpec);

#[derive(Default)]
struct ExportUpdates {
  merged: Vec<(ModuleIdentifier, bool, ExportsInfoData)>,
  nested: Vec<(ModuleIdentifier, Box<[DependencyExportsSpec]>)>,
  dependencies: Vec<(ModuleIdentifier, ModuleIdentifier)>,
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

/// Fill the reusable buffer and return whether the module needs a nested merge.
fn collect_module_exports_specs(
  module_id: &ModuleIdentifier,
  mg: &ModuleGraph,
  mg_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
  specs: &mut Vec<DependencyExportsSpec>,
) -> bool {
  let Some(mgm) = mg.module_graph_module_by_identifier(module_id) else {
    return false;
  };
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
  // Nested modules often have just one spec and hand off their buffer.
  specs.reserve_exact(capacity);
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
    specs.push((id, exports_spec));
  }
  has_nested_exports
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
      non_callable,
    } => {
      let global_export_info = DefaultExportInfo {
        can_mangle: *global_can_mangle,
        terminal_binding: global_terminal_binding,
        from: global_from,
        priority: *global_priority,
      };
      let parsed = ParsedExportSpec::single(
        name,
        inlinable.as_ref(),
        *this_free,
        *non_callable,
        &global_export_info,
      );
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
      non_callable,
    } => {
      let global_export_info = DefaultExportInfo {
        can_mangle: *global_can_mangle,
        terminal_binding: global_terminal_binding,
        from: global_from,
        priority: *global_priority,
      };
      let parsed = ParsedExportSpec::single(
        name,
        inlinable.as_ref(),
        *this_free,
        *non_callable,
        &global_export_info,
      );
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
  non_callable: bool,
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
        non_callable: false,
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
        non_callable: spec.non_callable.unwrap_or(false),
      },
    }
  }

  pub fn single(
    name: &'a Atom,
    inlinable: Option<&'a EvaluatedInlinableValue>,
    this_free: bool,
    non_callable: bool,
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
      non_callable,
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
    non_callable,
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
    non_callable,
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
    get_target_exports_info(export_info, mg, exports_info_artifact);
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
    non_callable,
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
    non_callable,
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

  let (target_exports_info, target_module) = get_target_exports_info(
    export_info.as_data(exports_info_artifact),
    mg,
    exports_info_artifact,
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

#[allow(clippy::fn_params_excessive_bools)]
fn set_export_base_info(
  export_info: &mut ExportInfoData,
  can_mangle: Option<bool>,
  terminal_binding: bool,
  inlinable: Option<&EvaluatedInlinableValue>,
  default_points_to_self: bool,
  this_free: bool,
  non_callable: bool,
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

  if non_callable && !export_info.non_callable() {
    export_info.set_non_callable(true);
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
