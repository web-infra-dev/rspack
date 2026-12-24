use std::cell::OnceCell;

use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  AsyncModulesArtifact, BuildMetaExportsType, Compilation, CompilationFinishModules, DependencyId,
  EvaluatedInlinableValue, ExportInfo, ExportInfoData, ExportNameOrSpec, ExportProvided,
  ExportsInfo, ExportsInfoArtifact, ExportsInfoData, ExportsOfExportsSpec, ExportsSpec,
  GetTargetResult, Logger, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection,
  ModuleIdentifier, NormalModule, Nullable, Plugin, SideEffectsStateArtifact, get_target,
  incremental::{self, IncrementalPasses},
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rustc_hash::FxHashMap;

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

    let mut dependents = IdentifierMap::<IdentifierSet>::default();
    let mut fixed_names = IdentifierSet::default();
    let mut batch = modules;
    while !batch.is_empty() {
      // Keep several refreshes together so they can share resolved suffixes.
      // The initial analysis has no such cache and can split freely.
      let modules: Vec<_> = std::mem::take(&mut batch).into_iter().collect();
      let mut results = modules
        .into_par_iter()
        .with_min_len(if fixed_names.is_empty() { 1 } else { 4 })
        .fold(Round::default, |mut round, id| {
          if !fixed_names.is_empty() && fixed_names.contains(&id) {
            self.refresh_links(id, &mut round);
          } else {
            self.analyze(id, &mut round);
          }
          round
        })
        .map(|round| round.updates)
        .collect::<Vec<_>>();

      // Publish all flat changes before nested specs can write other records.
      for result in &mut results {
        for local in result.locals.drain(..) {
          let info = self
            .exports_info_artifact
            .get_exports_info_data_mut(&local.module);
          let export = info.ensure_owned_export_info(&local.name);
          if set_export_base_info(
            export,
            local.can_mangle,
            local.terminal_binding,
            local.inlinable.as_ref(),
            false,
            local.this_free,
          ) {
            result.changed.push(local.module);
          }
        }
        for info in result.merged.drain(..) {
          self
            .exports_info_artifact
            .set_exports_info_by_id(info.id(), info);
        }
        for (owner, name, target) in result.links.drain(..) {
          owner
            .as_data_mut(self.exports_info_artifact)
            .named_exports_mut(&name)
            .expect("named reexport")
            .set_exports_info(target);
        }
      }
      for result in &mut results {
        for (id, specs) in result.nested.drain(..) {
          let mut changed = false;
          for (dep, spec) in specs {
            let (updated, edges) =
              process_exports_spec(self.mg, self.exports_info_artifact, &id, dep, &spec);
            changed |= updated;
            result.edges.extend(edges);
          }
          if changed {
            result.changed.push(id);
          }
        }
        fixed_names.extend(result.fixed_names.drain(..));
        for (source, consumer) in result.edges.drain(..) {
          dependents.entry(source).or_default().insert(consumer);
        }
      }
      if dependents.is_empty() {
        break;
      }
      // A newly discovered edge can be affected by a change in this same round.
      for id in results.into_iter().flat_map(|result| result.changed) {
        if let Some(consumers) = dependents.get(&id) {
          batch.extend(consumers);
        }
      }
    }
  }

  fn analyze(&self, id: ModuleIdentifier, round: &mut Round) {
    let specs = &mut round.specs;
    let Some(mgm) = self.mg.module_graph_module_by_identifier(&id) else {
      return;
    };
    let stars = OnceCell::new();
    let mut nested = false;
    let mut fixed = true;
    let mut last_source = None;
    for &dep in mgm.all_dependencies() {
      let dependency = self.mg.dependency_by_id(&dep);
      let reexport = dependency.downcast_ref::<ESMExportImportedSpecifierDependency>();
      let spec = if let Some(star) = reexport.filter(|dep| dep.name.is_none()) {
        star.get_exports_with_star_assignments(
          self.mg,
          self.mg_cache,
          self.exports_info_artifact,
          &stars,
        )
      } else {
        dependency.get_exports(self.mg, self.mg_cache, self.exports_info_artifact)
      };
      let Some(spec) = spec else { continue };
      nested |= spec.has_nested_exports();
      // Custom modules can override get_exports_type. For normal modules
      // only Dynamic consults __esModule and can change between rounds.
      fixed = fixed
        && match (reexport, spec.dependencies.as_deref()) {
          (Some(dep), Some([source])) if dep.name.is_some() => {
            // Aliases of the same source share its export type.
            last_source.replace(*source) == Some(*source)
              || self.mg.module_by_identifier(source).is_some_and(|module| {
                module.downcast_ref::<NormalModule>().is_some()
                  && module.build_meta().exports_type() != BuildMetaExportsType::Dynamic
              })
          }
          (None, None) => {
            matches!(spec.exports, ExportsOfExportsSpec::Single { .. })
              && spec.from.is_none()
              && spec.hide_export.is_none()
          }
          _ => false,
        };
      specs.push((dep, spec));
    }
    if specs.is_empty() {
      return;
    }
    if nested {
      round.updates.nested.push((id, std::mem::take(specs)));
      return;
    }

    // The common single local export only needs one write. The module was
    // reset before this round and has no edges that can schedule a revisit.
    if let [(_, spec)] = specs.as_mut_slice()
      && spec.from.is_none()
      && spec.dependencies.is_none()
      && spec.hide_export.is_none()
      && let ExportsOfExportsSpec::Single {
        name,
        inlinable,
        this_free,
      } = &mut spec.exports
    {
      round.updates.locals.push(LocalExport {
        module: id,
        name: name.clone(),
        inlinable: inlinable.take(),
        this_free: *this_free,
        can_mangle: spec.can_mangle,
        terminal_binding: spec.terminal_binding.unwrap_or(false),
      });
      specs.clear();
      return;
    }

    self.merge_flat(id, fixed, round);
  }

  fn merge_flat(&self, id: ModuleIdentifier, fixed: bool, round: &mut Round) {
    let updates = &mut round.updates;
    let mut info = self
      .exports_info_artifact
      .get_exports_info_data(&id)
      .clone();
    let mut changed = false;
    let start = updates.edges.len();
    for (dep, spec) in round.specs.drain(..) {
      let (defaults, updated) = prepare_exports(&mut info, dep, &spec);
      changed |= updated;
      for_each_export(&spec, &defaults, |parsed| {
        changed |= merge_export_without_nested(
          self.mg,
          self.exports_info_artifact,
          &id,
          &mut info,
          parsed,
          dep,
          updates,
        );
      });
      if let Some(sources) = spec.dependencies {
        for source in sources {
          updates.add_edge(source, id);
        }
      }
    }
    if fixed
      && updates.edges.len() > start
      && info
        .exports()
        .values_unordered()
        .all(|e| !e.target_is_set() || e.target().len() == 1)
    {
      updates.fixed_names.push(id);
    }
    if changed {
      updates.changed.push(id);
    }
    updates.merged.push(info);
  }

  // Only the nested exports reachable through these bindings can change.
  // Reuse the bindings themselves and publish just the links that moved.
  fn refresh_links(&self, id: ModuleIdentifier, round: &mut Round) {
    let updates = &mut round.updates;
    let info = self.exports_info_artifact.get_exports_info_data(&id);
    let start = updates.links.len();
    for export in info
      .exports()
      .values_unordered()
      .filter(|e| e.target_is_set())
    {
      let (target, source) = find_target_exports_info(
        self.mg,
        self.exports_info_artifact,
        info.id(),
        export,
        Some(&mut round.resolved),
      );
      if let Some(source) = source {
        updates.add_edge(source, id);
      }
      if export.exports_info() != target {
        updates.links.push((
          info.id(),
          export.name().expect("named reexport").clone(),
          target,
        ));
      }
    }
    if start != updates.links.len() {
      updates.changed.push(id);
    }
  }
}

struct LocalExport {
  module: ModuleIdentifier,
  name: Atom,
  inlinable: Option<EvaluatedInlinableValue>,
  this_free: bool,
  can_mangle: Option<bool>,
  terminal_binding: bool,
}

type Spec = (DependencyId, ExportsSpec);
type Link = (Option<ExportsInfo>, Option<ModuleIdentifier>);

// Drop scratch space on the worker before collecting the pending writes.
#[derive(Default)]
struct Round {
  specs: Vec<Spec>,
  resolved: FxHashMap<ExportInfo, Link>,
  updates: Updates,
}

#[derive(Default)]
struct Updates {
  locals: Vec<LocalExport>,
  merged: Vec<ExportsInfoData>,
  nested: Vec<(ModuleIdentifier, Vec<Spec>)>,
  links: Vec<(ExportsInfo, Atom, Option<ExportsInfo>)>,
  fixed_names: Vec<ModuleIdentifier>,
  changed: Vec<ModuleIdentifier>,
  edges: Vec<(ModuleIdentifier, ModuleIdentifier)>,
}

impl Updates {
  fn add_edge(&mut self, source: ModuleIdentifier, consumer: ModuleIdentifier) {
    let edge = (source, consumer);
    if self.edges.last() != Some(&edge) {
      self.edges.push(edge);
    }
  }
}

/// Defaults inherited by the individual names of one export spec.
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

/// Initialize the module-wide fields before merging individual names.
fn prepare_exports<'a>(
  info: &mut ExportsInfoData,
  dep: DependencyId,
  spec: &'a ExportsSpec,
) -> (DefaultExportInfo<'a>, bool) {
  if let Some(hidden) = &spec.hide_export {
    for name in hidden {
      info.ensure_owned_export_info(name).unset_target(&dep);
    }
  }
  let defaults = DefaultExportInfo {
    can_mangle: spec.can_mangle,
    terminal_binding: spec.terminal_binding.unwrap_or_default(),
    from: spec.from.as_ref(),
    priority: spec.priority,
  };
  let from = spec.from.as_ref().map(|_| dep);
  let changed = matches!(spec.exports, ExportsOfExportsSpec::UnknownExports)
    && info.set_unknown_exports_provided(
      spec.can_mangle.unwrap_or_default(),
      spec.exclude_exports.as_ref(),
      from,
      from,
      spec.priority,
    );
  (defaults, changed)
}

fn for_each_export<'a>(
  spec: &'a ExportsSpec,
  defaults: &'a DefaultExportInfo<'a>,
  mut visit: impl FnMut(ParsedExportSpec<'a>),
) {
  match &spec.exports {
    ExportsOfExportsSpec::Names(names) => {
      for name in names {
        visit(ParsedExportSpec::new(name, defaults));
      }
    }
    ExportsOfExportsSpec::Single {
      name,
      inlinable,
      this_free,
    } => {
      visit(ParsedExportSpec::single(
        name,
        inlinable.as_ref(),
        *this_free,
        defaults,
      ));
    }
    ExportsOfExportsSpec::NoExports | ExportsOfExportsSpec::UnknownExports => {}
  }
}

/// Apply a spec that may allocate or update nested exports in the artifact.
pub fn process_exports_spec(
  mg: &ModuleGraph,
  exports_info_artifact: &mut ExportsInfoArtifact,
  module_id: &ModuleIdentifier,
  dep_id: DependencyId,
  spec: &ExportsSpec,
) -> (bool, Vec<(ModuleIdentifier, ModuleIdentifier)>) {
  let mut dependencies = vec![];
  let info = exports_info_artifact.get_exports_info(module_id);
  let (defaults, mut changed) =
    prepare_exports(info.as_data_mut(exports_info_artifact), dep_id, spec);
  for_each_export(spec, &defaults, |parsed| {
    changed |= merge_export(
      mg,
      exports_info_artifact,
      module_id,
      info,
      parsed,
      &defaults,
      dep_id,
      &mut dependencies,
    );
  });
  if let Some(sources) = &spec.dependencies {
    dependencies.extend(sources.iter().map(|source| (*source, *module_id)));
  }
  (changed, dependencies)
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
  updates: &mut Updates,
) -> bool {
  let mut changed = false;
  let owner = exports_info.id();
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
    find_target_exports_info(mg, exports_info_artifact, owner, export_info, None);
  if let Some(target_module) = target_module {
    updates.add_edge(target_module, *module_id);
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
    exports_info,
    export_info.as_data(exports_info_artifact),
    None,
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
  owner: ExportsInfo,
  export_info: &ExportInfoData,
  cache: Option<&mut FxHashMap<ExportInfo, Link>>,
) -> Link {
  if !export_info.target_is_set() {
    return (None, None);
  }

  // A single-name chain needs only its final module and nested exports.
  // Restart from the root for branching or implicit targets so get_target
  // owns the cycle guard for the entire general traversal.
  let mut current = export_info;
  let mut visited = SsoHashSet::new();
  let result = loop {
    if current.target().len() != 1 {
      break None;
    }
    let edge = current.target().values().next().expect("single target");
    let Some(module) = edge
      .dependency
      .and_then(|dep| mg.module_identifier_by_dependency_id(&dep))
    else {
      break None;
    };
    let info = exports_info_artifact.get_exports_info_data(module);
    let Some(path) = edge.export.as_deref() else {
      break Some((Some(info.id()), Some(*module)));
    };
    let [name] = path else { break None };
    // The root may only exist in the pending write, not in the snapshot.
    if info.id() == owner && Some(name) == export_info.name() {
      return (None, None);
    }
    let next = info.get_read_only_export_info(name);
    if !next.target_is_set() || next.target().is_empty() {
      break Some((next.exports_info(), Some(*module)));
    }
    if next.name().is_none() {
      break None;
    }
    let key = next.id();
    if let Some(link) = cache.as_ref().and_then(|memo| memo.get(&key)) {
      break Some(*link);
    }
    if !visited.insert(key) {
      return (None, None);
    }
    current = next;
  };

  if let Some(link) = result {
    // Share successful suffixes only between reads of the same snapshot.
    // A merge has a pending root that might close a different cycle.
    if let Some(cache) = cache {
      for key in visited {
        cache.insert(key, link);
      }
    }
    return link;
  }

  let Some(GetTargetResult::Target(target)) =
    get_target(export_info, mg, exports_info_artifact, &|_| true)
  else {
    return (None, None);
  };
  let nested = exports_info_artifact
    .get_exports_info_data(&target.module)
    .get_nested_exports_info(exports_info_artifact, target.export.as_deref());
  (nested.map(ExportsInfoData::id), Some(target.module))
}
