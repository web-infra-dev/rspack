use std::{
  collections::VecDeque,
  sync::{Arc, OnceLock},
};

use itertools::Itertools;
use rayon::prelude::*;
use rspack_collections::{IdentifierIndexSet, IdentifierMap, IdentifierSet, SsoHashSet};
use rspack_core::{
  BoxModule, ChunkGraph, ChunkUkey, Compilation, CompilationOptimizeChunkModules,
  ConcatenationBailout, ConstDependency, DependenciesBlock, Dependency, DependencyId,
  DependencyType, ExportInfoData, ExportMode, ExportProvided, ExportsInfoArtifact, GetTargetResult,
  ImportPhase, LibIdentOptions, Logger, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleGraphConnection, ModuleGraphConnectionId, ModuleGraphModule, ModuleIdentifier,
  NormalModule, OptimizationBailoutItem, OptimizationBailoutReason, Plugin, RuntimeCondition,
  RuntimeSpec, RuntimeSpecMap, SideEffectsStateArtifact, SourceType,
  concatenated_module::{ConcatenatedModule, RootModuleContext, is_esm_dep_like},
  ensure_cached_readable_identifier, filter_runtime, get_cached_readable_identifier, get_target,
  incremental::IncrementalPasses,
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{concat_string, itoa, sort::SortExt};
use rustc_hash::{FxHashMap, FxHashSet as HashSet};
use smallvec::SmallVec;
use triomphe::ThinArc;

use crate::{
  dependency::ESMExportImportedSpecifierDependency,
  parser_and_generator::JavaScriptParserAndGenerator,
};

fn is_plain_export_star(
  dependency: &ESMExportImportedSpecifierDependency,
  module_graph: &ModuleGraph,
) -> bool {
  dependency.name.is_none() && dependency.get_ids(module_graph).is_empty()
}

fn can_reference_unknown_empty_commonjs_without_wrapper(
  dependency: &dyn Dependency,
  module_graph: &ModuleGraph,
) -> bool {
  if dependency.get_phase() != ImportPhase::Evaluation {
    return false;
  }

  match dependency.dependency_type() {
    // Import declarations and reexports also create their more specific dependencies. Those
    // dependencies below decide whether a binding would require the CommonJS wrapper.
    DependencyType::EsmImport | DependencyType::EsmExportImport => true,
    DependencyType::EsmExportImportedSpecifier => dependency
      .downcast_ref::<ESMExportImportedSpecifierDependency>()
      .is_some_and(|dependency| is_plain_export_star(dependency, module_graph)),
    _ => false,
  }
}

fn is_export_info_from_dependencies(
  export_info: &ExportInfoData,
  dependencies: &HashSet<DependencyId>,
) -> bool {
  if dependencies.is_empty() {
    return false;
  }
  let targets = export_info.get_max_target();
  !targets.is_empty()
    && targets.values().all(|target| {
      target
        .dependency
        .is_some_and(|dependency| dependencies.contains(&dependency))
    })
}

fn get_unknown_empty_commonjs_candidates(
  module_ids: &[ModuleIdentifier],
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> IdentifierSet {
  module_ids
    .iter()
    .filter_map(|module_id| {
      let module = module_graph.module_by_identifier(module_id)?;
      // Most modules never qualify. Avoid export and incoming-edge analysis for those modules.
      if module.build_info().module_exports_accessed != Some(false)
        || !module.module_type().is_js_auto()
        || module.build_meta().esm()
        || !module.build_info().strict
      {
        return None;
      }
      let exports_info = exports_info_artifact.get_exports_info_data(module_id);
      if !matches!(
        exports_info.other_exports_info().provided(),
        Some(ExportProvided::Unknown)
      ) {
        return None;
      }
      // Replacements can inject unwalked factory bindings, e.g. DefinePlugin injecting `exports`.
      // Empty replacements only remove source, including the original strict directive.
      if module
        .build_result()
        .presentational_dependencies
        .iter()
        .any(|dependency| {
          dependency
            .as_any()
            .downcast_ref::<ConstDependency>()
            .is_some_and(|dependency| !dependency.content.is_empty())
        })
      {
        return None;
      }
      let safe_imports = module_graph
        .get_incoming_connections(module_id)
        .all(|connection| {
          // Ignore only connections that are inactive in every runtime. A namespace used by
          // another entry must still retain the wrapper, even if unused in this one.
          if !connection.is_active(
            module_graph,
            None,
            module_graph_cache,
            side_effects_state_artifact,
            exports_info_artifact,
          ) {
            return true;
          }
          let dependency = module_graph.dependency_by_id(&connection.dependency_id);
          // A star reexport does not expose the CommonJS object itself. Missing names are
          // omitted from the ESM barrel's surface during concatenation code generation.
          can_reference_unknown_empty_commonjs_without_wrapper(dependency, module_graph)
        });
      safe_imports.then_some(*module_id)
    })
    .collect()
}

/// Collects the modules to which `export *` adds names that are only known at runtime, either
/// directly or through further ES modules.
///
/// Starts from the modules that reexport such names directly and only follows `export *` edges, each
/// at most once, so neither long barrel chains nor other connections make it slow.
fn get_modules_with_runtime_star_reexports(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  safe_unknown_empty_commonjs_modules: &IdentifierSet,
) -> IdentifierSet {
  let has_unknown_exports = |module_id: &ModuleIdentifier| {
    matches!(
      exports_info_artifact
        .get_exports_info_data(module_id)
        .other_exports_info()
        .provided(),
      Some(ExportProvided::Unknown)
    )
  };

  let mut result = IdentifierSet::default();
  let mut queue = vec![];
  // ES modules with unknown exports, and the modules that reexport them with `export *`.
  let mut reexported_by: IdentifierMap<Vec<ModuleIdentifier>> = IdentifierMap::default();
  for (module_id, module) in module_graph.modules() {
    for dependency_id in &module.build_info().all_star_exports {
      let Some(target) = module_graph.get_module_by_dependency_id(dependency_id) else {
        continue;
      };
      let target_id = target.identifier();
      if !has_unknown_exports(&target_id) {
        continue;
      }
      if target.build_meta().esm() {
        reexported_by.entry(target_id).or_default().push(*module_id);
      } else if !safe_unknown_empty_commonjs_modules.contains(&target_id)
        && result.insert(*module_id)
      {
        queue.push(*module_id);
      }
    }
  }
  while let Some(module_id) = queue.pop() {
    for origin_id in reexported_by.get(&module_id).into_iter().flatten() {
      if result.insert(*origin_id) {
        queue.push(*origin_id);
      }
    }
  }
  result
}

fn get_ignorable_dynamic_star_export_dependencies(
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  safe_unknown_empty_commonjs_modules: &IdentifierSet,
  exports_info_artifact: &ExportsInfoArtifact,
) -> HashSet<DependencyId> {
  safe_unknown_empty_commonjs_modules
    .iter()
    .flat_map(|module_id| module_graph.get_incoming_connections(module_id))
    .filter_map(|connection| {
      let dependency = module_graph
        .dependency_by_id(&connection.dependency_id)
        .downcast_ref::<ESMExportImportedSpecifierDependency>()?;
      if dependency.get_phase() != ImportPhase::Evaluation
        || !is_plain_export_star(dependency, module_graph)
        || !matches!(
          dependency.get_mode(
            module_graph,
            None,
            module_graph_cache,
            exports_info_artifact,
          ),
          ExportMode::DynamicReexport(_)
        )
      {
        return None;
      }
      Some(connection.dependency_id)
    })
    .collect()
}

#[derive(Default)]
struct ModuleSelection {
  can_be_root: bool,
  can_be_inner: bool,
  reason: Option<ConcatenationBailout>,
  // Entry and deferred-import restrictions can coexist with dynamic exports.
  // Keep the flags inline instead of allocating a list for every such module.
  entry: bool,
  deferred: bool,
}

impl ModuleSelection {
  fn rejected(reason: ConcatenationBailout) -> Self {
    Self {
      reason: Some(reason),
      ..Default::default()
    }
  }

  fn record_bailouts(self, graph: &mut ModuleGraph, module: ModuleIdentifier) {
    let count =
      usize::from(self.reason.is_some()) + usize::from(self.entry) + usize::from(self.deferred);
    if count == 0 {
      return;
    }
    let bailouts = graph.get_optimization_bailout_mut(&module);
    bailouts.reserve_exact(count);
    let mut add = |reason| bailouts.push(OptimizationBailoutItem::Concatenation { module, reason });
    if let Some(reason) = self.reason {
      add(reason);
    }
    if self.entry {
      add(ConcatenationBailout::Entry);
    }
    if self.deferred {
      add(ConcatenationBailout::Deferred);
    }
  }
}

#[derive(Debug)]
enum Warning {
  Id(ModuleIdentifier),
  // A failure can propagate to several candidates in this root's search.
  // They share the detail, but each candidate has its own prefix.
  Problem {
    cause: ConcatenationProblem,
    detail: OnceLock<String>,
  },
}

impl Warning {
  fn problem(cause: ConcatenationProblem) -> Arc<Self> {
    Arc::new(Self::Problem {
      cause,
      detail: OnceLock::new(),
    })
  }
}

type NamedChunks = FxHashMap<ChunkUkey, Option<Box<str>>>;

#[derive(Debug)]
enum ConcatenationProblem {
  MissingChunks {
    module: ModuleIdentifier,
    root_chunks: Arc<NamedChunks>,
    module_chunks: Arc<NamedChunks>,
  },
  ReferencedFromNonModule {
    module: ModuleIdentifier,
  },
  RuntimeDependent {
    module: ModuleIdentifier,
    expected_runtime: Arc<RuntimeSpec>,
    modules: SharedSlice<(ModuleIdentifier, RuntimeCondition)>,
  },
  ReferencedFromDifferentChunks {
    module: ModuleIdentifier,
    root_chunks: Arc<SsoHashSet<ChunkUkey>>,
    incoming_modules: CachedIncomingModules,
  },
  UnsupportedSyntax {
    module: ModuleIdentifier,
    modules: Vec<(ModuleIdentifier, Vec<&'static str>)>,
  },
}

impl ConcatenationProblem {
  fn module(&self) -> ModuleIdentifier {
    match self {
      Self::MissingChunks { module, .. }
      | Self::ReferencedFromNonModule { module }
      | Self::RuntimeDependent { module, .. }
      | Self::ReferencedFromDifferentChunks { module, .. }
      | Self::UnsupportedSyntax { module, .. } => *module,
    }
  }

  fn format(&self, module_graph: &ModuleGraph, compilation: &Compilation) -> String {
    let module = self.module();
    let module_readable_identifier = get_cached_readable_identifier(
      &module,
      module_graph,
      &compilation.module_static_cache,
      &compilation.options.context,
    );

    match self {
      Self::MissingChunks {
        root_chunks,
        module_chunks,
        ..
      } => {
        fn chunk_name(name: &Option<Box<str>>) -> &str {
          name.as_deref().unwrap_or("unnamed chunk(s)")
        }
        let mut missing_chunks = root_chunks
          .iter()
          .filter(|(chunk, _)| !module_chunks.contains_key(chunk))
          .map(|(_, name)| chunk_name(name))
          .collect::<Vec<_>>();
        missing_chunks.sort_introsort();
        let mut chunks = module_chunks.values().map(chunk_name).collect::<Vec<_>>();
        chunks.sort_introsort();
        format!(
          "Module {} is not in the same chunk(s) (expected in chunk(s) {}, module is in chunk(s) {})",
          module_readable_identifier,
          missing_chunks.join(", "),
          chunks.join(", ")
        )
      }
      Self::ReferencedFromNonModule { .. } => {
        format!("Module {module_readable_identifier} is referenced")
      }
      Self::RuntimeDependent {
        expected_runtime,
        modules,
        ..
      } => {
        format!(
          "Module {} is runtime-dependent referenced by these modules: {}",
          module_readable_identifier,
          as_slice(modules)
            .iter()
            .map(|(origin_module, runtime_condition)| {
              let readable_identifier = get_cached_readable_identifier(
                origin_module,
                module_graph,
                &compilation.module_static_cache,
                &compilation.options.context,
              );
              format!(
                "{} (expected runtime {}, module is only referenced in {})",
                readable_identifier,
                expected_runtime.with_names(&compilation.runtime_names),
                runtime_condition
                  .as_spec()
                  .expect("should be spec")
                  .with_names(&compilation.runtime_names)
              )
            })
            .collect::<Vec<_>>()
            .join(", ")
        )
      }
      Self::ReferencedFromDifferentChunks {
        root_chunks,
        incoming_modules,
        ..
      } => {
        let mut names: Vec<_> = as_slice(incoming_modules)
          .iter()
          .filter(|origin| origin.misses_root_chunks(root_chunks))
          .map(|origin| {
            get_cached_readable_identifier(
              &origin.module_identifier,
              module_graph,
              &compilation.module_static_cache,
              &compilation.options.context,
            )
          })
          .collect();
        names.sort_introsort();
        format!(
          "Module {} is referenced from different chunks by these modules: {}",
          module_readable_identifier,
          names.join(", ")
        )
      }
      Self::UnsupportedSyntax { modules, .. } => {
        let names = modules
          .iter()
          .map(|(origin_module, dependency_names)| {
            let readable_identifier = get_cached_readable_identifier(
              origin_module,
              module_graph,
              &compilation.module_static_cache,
              &compilation.options.context,
            );
            format!(
              "{} (referenced with {})",
              readable_identifier,
              dependency_names.iter().sorted_unstable().join(",")
            )
          })
          .collect::<Vec<_>>();

        format!(
          "Module {} is referenced from these modules with unsupported syntax: {}",
          module_readable_identifier,
          names.join(", ")
        )
      }
    }
  }
}

#[derive(Debug, Clone)]
pub struct ConcatConfiguration {
  pub root_module: ModuleIdentifier,
  runtime: Option<RuntimeSpec>,
  modules: IdentifierIndexSet,
  warnings: Vec<(ModuleIdentifier, Arc<Warning>)>,
}

impl ConcatConfiguration {
  pub fn new(root_module: ModuleIdentifier, runtime: Option<RuntimeSpec>) -> Self {
    let mut modules = IdentifierIndexSet::default();
    modules.insert(root_module);

    ConcatConfiguration {
      root_module,
      runtime,
      modules,
      warnings: Vec::new(),
    }
  }

  fn add(&mut self, module: ModuleIdentifier) {
    self.modules.insert(module);
  }

  fn has(&self, module: &ModuleIdentifier) -> bool {
    self.modules.contains(module)
  }

  fn is_empty(&self) -> bool {
    self.modules.len() == 1
  }

  fn add_warning(&mut self, module: ModuleIdentifier, problem: Arc<Warning>) {
    // Each candidate is visited at most once per root.
    self.warnings.push((module, problem));
  }

  fn into_warnings_sorted(mut self) -> Vec<(ModuleIdentifier, Arc<Warning>)> {
    self.warnings.sort_introsort_by_key(|(id, _)| *id);
    self.warnings
  }

  fn get_modules(&self) -> &IdentifierIndexSet {
    &self.modules
  }

  fn snapshot(&self) -> usize {
    self.modules.len()
  }

  fn rollback(&mut self, snapshot: usize) {
    let modules = &mut self.modules;
    let len = modules.len();
    for _ in snapshot..len {
      modules.pop();
    }
  }
}

#[plugin]
#[derive(Debug, Default)]
pub struct ModuleConcatenationPlugin;

// Keep each cached list one pointer wide. A cached empty list needs no allocation
// and remains distinct from a cache miss.
type SharedSlice<T> = Option<ThinArc<(), T>>;

fn shared_slice<T>(items: Vec<T>) -> SharedSlice<T> {
  (!items.is_empty()).then(|| ThinArc::from_header_and_iter((), items.into_iter()))
}

fn as_slice<T>(items: &SharedSlice<T>) -> &[T] {
  items.as_ref().map_or(&[], |arc| &arc.slice)
}

#[derive(Default)]
pub struct RuntimeIdentifierCache<T> {
  no_runtime_map: IdentifierMap<T>,
  runtime_map: RuntimeSpecMap<IdentifierMap<T>>,
  first_runtime_capacity: usize,
}

struct ModuleGraphArtifacts<'a> {
  mg_cache: &'a ModuleGraphCacheArtifact,
  side_effects_state_artifact: &'a SideEffectsStateArtifact,
  exports_info_artifact: &'a ExportsInfoArtifact,
}

struct ConcatenationSearchContext<'a> {
  compilation: &'a Compilation,
  root_chunks: &'a Arc<SsoHashSet<ChunkUkey>>,
  runtime: &'a RuntimeSpec,
  shared_runtime: Option<&'a RuntimeSpec>,
  possible_modules: &'a IdentifierSet,
  module_cache: &'a IdentifierMap<NoRuntimeModuleCache>,
}

impl ConcatenationSearchContext<'_> {
  fn module_graph_artifacts(&self) -> ModuleGraphArtifacts<'_> {
    ModuleGraphArtifacts {
      mg_cache: &self.compilation.module_graph_cache_artifact,
      side_effects_state_artifact: &self
        .compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      exports_info_artifact: &self.compilation.exports_info_artifact,
    }
  }
}

struct ConcatenationSearchState<'a> {
  candidates: &'a mut IdentifierSet,
  failure_cache: &'a mut IdentifierMap<Arc<Warning>>,
  incoming_modules_cache: &'a mut RuntimeIdentifierCache<IncomingModulesCacheEntry>,
  statistics: &'a mut Statistics,
  imports_cache: &'a mut RuntimeIdentifierCache<SharedSlice<ModuleIdentifier>>,
}

#[derive(Default)]
struct RootSearchScratch {
  failure_cache: IdentifierMap<Arc<Warning>>,
  candidates_visited: IdentifierSet,
  candidates: VecDeque<ModuleIdentifier>,
  import_candidates: IdentifierSet,
}

impl RootSearchScratch {
  fn reset(&mut self) {
    self.failure_cache.clear();
    self.candidates_visited.clear();
    self.candidates.clear();
    self.import_candidates.clear();
  }
}

impl<T> RuntimeIdentifierCache<T> {
  fn with_capacity(first_runtime_capacity: usize) -> Self {
    Self {
      no_runtime_map: IdentifierMap::default(),
      runtime_map: RuntimeSpecMap::new(),
      first_runtime_capacity,
    }
  }

  fn insert(&mut self, module: ModuleIdentifier, runtime: Option<&RuntimeSpec>, value: T) {
    if let Some(runtime) = runtime {
      if let Some(map) = self.runtime_map.get_mut(runtime) {
        map.insert(module, value);
      } else {
        // Reserve for the common single-runtime case only once across all entries.
        let capacity = std::mem::take(&mut self.first_runtime_capacity);
        let mut map = IdentifierMap::with_capacity_and_hasher(capacity, Default::default());
        map.insert(module, value);
        self.runtime_map.set(runtime.bits().clone(), map);
      }
    } else {
      self.no_runtime_map.insert(module, value);
    }
  }

  fn get(&self, module: &ModuleIdentifier, runtime: Option<&RuntimeSpec>) -> Option<&T> {
    if let Some(runtime) = runtime {
      let map = self.runtime_map.get(runtime)?;

      map.get(module)
    } else {
      self.no_runtime_map.get(module)
    }
  }
}

impl OptimizationBailoutReason for Warning {
  fn message(
    &self,
    module: ModuleIdentifier,
    module_graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> String {
    const PREFIX: &str = "ModuleConcatenation bailout: Cannot concat with ";
    match self {
      Warning::Problem { cause, detail } => {
        let detail = detail.get_or_init(|| cause.format(module_graph, compilation));
        concat_string!(PREFIX, module.as_str(), ": ", detail)
      }
      Warning::Id(id) => {
        // Importers report the last candidate reason, even when root warnings follow it.
        let detail = module_graph
          .get_optimization_bailout(id)
          .iter()
          .rev()
          .find_map(|item| match item {
            OptimizationBailoutItem::Concatenation { reason, .. } => {
              Some(reason.detail(*id, compilation))
            }
            _ => None,
          });
        let (separator, detail) = detail.as_deref().map_or(("", ""), |s| (": ", s));
        if *id == module {
          concat_string!(PREFIX, module.as_str(), separator, detail)
        } else {
          concat_string!(
            PREFIX,
            module.as_str(),
            " because of ",
            id.as_str(),
            separator,
            detail
          )
        }
      }
    }
  }
}

impl ModuleConcatenationPlugin {
  fn get_imports(
    mg: &ModuleGraph,
    artifacts: &ModuleGraphArtifacts,
    mi: ModuleIdentifier,
    runtime: Option<&RuntimeSpec>,
    shared_runtime: Option<&RuntimeSpec>,
    imports_cache: &mut RuntimeIdentifierCache<SharedSlice<ModuleIdentifier>>,
    module_cache: &IdentifierMap<NoRuntimeModuleCache>,
  ) -> SharedSlice<ModuleIdentifier> {
    if let Some(imports) = imports_cache.get(&mi, runtime) {
      return imports.clone();
    }

    let cached = module_cache.get(&mi).expect("should have module");

    const LINEAR_LOOKUP_LIMIT: usize = 64;
    let mut imports = Vec::with_capacity(cached.connections.len().min(LINEAR_LOOKUP_LIMIT));
    let mut lookups = 0;
    let mut seen: Option<IdentifierSet> = None;
    let reuse = ConnectionActivityReuse::new(cached.runtime(shared_runtime), runtime);
    for connection in &cached.connections {
      if !connection.can_concatenate {
        continue;
      }

      let reusable = reuse.can_reuse(connection.active);
      if reusable && !connection.active {
        continue;
      }

      // Count lookups, including duplicates, so repeated references cannot keep scanning the list.
      if lookups == LINEAR_LOOKUP_LIMIT {
        seen = Some(imports.iter().copied().collect());
      }
      lookups += 1;

      let target = connection.module_identifier;
      let duplicate = match &mut seen {
        Some(seen) if reusable => !seen.insert(target),
        Some(seen) => seen.contains(&target),
        None => imports.contains(&target),
      };
      if duplicate {
        continue;
      }

      // An inactive connection must not hide a later active one to the same target.
      if !reusable {
        if !mg
          .connection_by_id(&connection.connection_id)
          .expect("should have connection")
          .is_target_active(
            mg,
            runtime,
            artifacts.mg_cache,
            artifacts.side_effects_state_artifact,
            artifacts.exports_info_artifact,
          )
        {
          continue;
        }
        if let Some(seen) = &mut seen {
          seen.insert(target);
        }
      }

      imports.push(target);
    }

    let imports = shared_slice(imports);
    imports_cache.insert(mi, runtime, imports.clone());
    imports
  }

  fn get_incoming_modules(
    context: &ConcatenationSearchContext<'_>,
    state: &mut ConcatenationSearchState<'_>,
    module_id: ModuleIdentifier,
    cached: &NoRuntimeModuleCache,
  ) -> std::result::Result<CachedIncomingModules, RuntimeDependentBailout> {
    if let Some(incomings) = state
      .incoming_modules_cache
      .get(&module_id, Some(context.runtime))
    {
      return match incomings {
        IncomingModulesCacheEntry::Modules(incomings) => Ok(incomings.clone()),
        IncomingModulesCacheEntry::RuntimeDependent(bailout) => Err(bailout.clone()),
      };
    }

    let incoming_modules = Self::compute_incoming_modules(context, cached);
    match &incoming_modules {
      Ok(incomings) => state.incoming_modules_cache.insert(
        module_id,
        Some(context.runtime),
        IncomingModulesCacheEntry::Modules(incomings.clone()),
      ),
      Err(bailout) => state.incoming_modules_cache.insert(
        module_id,
        Some(context.runtime),
        IncomingModulesCacheEntry::RuntimeDependent(bailout.clone()),
      ),
    }
    incoming_modules
  }

  fn compute_incoming_modules(
    context: &ConcatenationSearchContext<'_>,
    cached: &NoRuntimeModuleCache,
  ) -> std::result::Result<CachedIncomingModules, RuntimeDependentBailout> {
    let compilation = context.compilation;
    let runtime = context.runtime;
    let module_cache = context.module_cache;
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
    let module_graph = compilation.get_module_graph();
    let module_graph_artifacts = context.module_graph_artifacts();
    let mut modules = Vec::with_capacity(cached.incomings.from_modules.len());

    let reuse = ConnectionActivityReuse::new(cached.runtime(context.shared_runtime), Some(runtime));
    let is_active = |connection: &CachedIncomingConnection| {
      connection.is_active(&reuse, module_graph, runtime, &module_graph_artifacts)
    };

    // The root's chunks are a subset of this module's chunks. An importer
    // covering this module therefore covers every root that reaches here.
    let origin_chunks = |origin, cache: Option<&NoRuntimeModuleCache>| match cache {
      Some(importer) if cached.chunks.is_subset(&importer.chunks) => None,
      Some(importer) => Some(Arc::clone(&importer.chunks)),
      None => Some(Arc::new(chunk_graph.get_module_chunks(origin).clone())),
    };
    let intersects_runtime = |origin, cache: Option<&NoRuntimeModuleCache>| match cache {
      Some(importer) => {
        context.shared_runtime.is_some() || !runtime.is_disjoint(importer.runtime(None))
      }
      None => chunk_graph
        .try_get_module_chunks(&origin)
        .is_some_and(|chunks| {
          chunks
            .iter()
            .any(|chunk| !runtime.is_disjoint(chunk_by_ukey.expect_get(chunk).runtime()))
        }),
    };
    let needs_runtime_condition = runtime.len() > 1;
    // Keep the common single-runtime path free of the per-origin connection vectors that the
    // multi-runtime condition analysis needs.
    if !needs_runtime_condition {
      for (origin_module, connections) in &cached.incomings.from_modules {
        let origin_cache = module_cache.get(origin_module);
        if !intersects_runtime(*origin_module, origin_cache) {
          continue;
        }

        let mut has_active_connection = false;
        let mut has_non_esm_connection = false;
        for connection in connections {
          if is_active(connection) {
            has_active_connection = true;
            has_non_esm_connection |= !connection.is_esm;
          }
        }

        if has_active_connection {
          modules.push(CachedIncomingModule {
            module_identifier: *origin_module,
            chunks: origin_chunks(*origin_module, origin_cache),
            has_non_esm_connection,
          });
        }
      }
    } else {
      let mut incoming_connections_from_modules =
        Vec::with_capacity(cached.incomings.from_modules.len());
      for (origin_module, connections) in &cached.incomings.from_modules {
        let origin_cache = module_cache.get(origin_module);
        if !intersects_runtime(*origin_module, origin_cache) {
          continue;
        }

        let active_connections = connections
          .iter()
          .filter(|connection| is_active(connection))
          .collect::<Vec<_>>();

        if !active_connections.is_empty() {
          modules.push(CachedIncomingModule {
            module_identifier: *origin_module,
            chunks: origin_chunks(*origin_module, origin_cache),
            has_non_esm_connection: active_connections
              .iter()
              .any(|connection| !connection.is_esm),
          });
          incoming_connections_from_modules.push((*origin_module, active_connections));
        }
      }

      let mut runtime_dependent_modules = Vec::new();
      'outer: for (origin_module, connections) in &incoming_connections_from_modules {
        let mut current_runtime_condition = RuntimeCondition::Boolean(false);
        for cached_connection in connections {
          let connection = module_graph
            .connection_by_id(&cached_connection.connection_id)
            .expect("should have connection");
          let runtime_condition = filter_runtime(Some(runtime), |runtime| {
            connection.is_target_active(
              module_graph,
              runtime,
              module_graph_artifacts.mg_cache,
              module_graph_artifacts.side_effects_state_artifact,
              module_graph_artifacts.exports_info_artifact,
            )
          });

          if runtime_condition == RuntimeCondition::Boolean(false) {
            continue;
          }

          if runtime_condition == RuntimeCondition::Boolean(true) {
            continue 'outer;
          }

          if current_runtime_condition != RuntimeCondition::Boolean(false) {
            current_runtime_condition
              .as_spec_mut()
              .expect("should be spec")
              .extend(runtime_condition.as_spec().expect("should be spec"));
          } else {
            current_runtime_condition = runtime_condition;
          }
        }

        if current_runtime_condition != RuntimeCondition::Boolean(false) {
          runtime_dependent_modules.push((*origin_module, current_runtime_condition));
        }
      }

      if !runtime_dependent_modules.is_empty() {
        return Err(RuntimeDependentBailout {
          expected_runtime: Arc::new(runtime.clone()),
          modules: shared_slice(runtime_dependent_modules),
        });
      }
    }

    // try_to_add reports the first importer that fails, so traversal order is observable.
    modules.sort_unstable_by_key(|module| module.module_identifier);
    Ok(shared_slice(modules))
  }

  fn try_to_add(
    context: &ConcatenationSearchContext<'_>,
    state: &mut ConcatenationSearchState<'_>,
    config: &mut ConcatConfiguration,
    module_id: &ModuleIdentifier,
    rollback_on_failure: bool,
  ) -> Option<Arc<Warning>> {
    if let Some(cache_entry) = state.failure_cache.get(module_id) {
      state.statistics.cached += 1;
      return Some(cache_entry.clone());
    }

    if config.has(module_id) {
      state.statistics.already_in_config += 1;
      return None;
    }

    let compilation = context.compilation;
    let runtime = context.runtime;
    let root_chunks = context.root_chunks;
    let module_cache = context.module_cache;
    let module_graph = compilation.get_module_graph();
    let module_graph_artifacts = context.module_graph_artifacts();

    if !context.possible_modules.contains(module_id) {
      state.statistics.invalid_module += 1;
      let problem = Arc::new(Warning::Id(*module_id));
      state.failure_cache.insert(*module_id, problem.clone());
      return Some(problem);
    }

    let cached = module_cache
      .get(module_id)
      .expect("should have module cache");
    if !root_chunks.is_subset(&cached.chunks) {
      let problem = Warning::problem(ConcatenationProblem::MissingChunks {
        module: *module_id,
        root_chunks: module_cache[&config.root_module].named_chunks(compilation),
        module_chunks: cached.named_chunks(compilation),
      });

      state.statistics.incorrect_chunks += 1;
      state.failure_cache.insert(*module_id, problem.clone());
      return Some(problem);
    }

    let incomings = &cached.incomings;

    if !incomings.from_non_modules.is_empty() {
      let reuse =
        ConnectionActivityReuse::new(cached.runtime(context.shared_runtime), Some(runtime));
      let has_active_non_modules_connections =
        incomings.from_non_modules.iter().any(|connection| {
          connection.is_active(&reuse, module_graph, runtime, &module_graph_artifacts)
        });

      // TODO: ADD module connection explanations
      if has_active_non_modules_connections {
        let problem =
          Warning::problem(ConcatenationProblem::ReferencedFromNonModule { module: *module_id });
        state.statistics.incorrect_dependency += 1;
        state.failure_cache.insert(*module_id, problem.clone());
        return Some(problem);
      }
    }

    let incoming_modules = match Self::get_incoming_modules(context, state, *module_id, cached) {
      Ok(incoming_modules) => incoming_modules,
      Err(bailout) => {
        let problem = bailout.warning(*module_id);
        state.statistics.incorrect_runtime_condition += 1;
        state.failure_cache.insert(*module_id, problem.clone());
        return Some(problem);
      }
    };

    let origins = as_slice(&incoming_modules);
    if origins
      .iter()
      .any(|origin| origin.misses_root_chunks(root_chunks))
    {
      state.statistics.incorrect_chunks_of_importer += 1;
      let problem = Warning::problem(ConcatenationProblem::ReferencedFromDifferentChunks {
        module: *module_id,
        root_chunks: Arc::clone(root_chunks),
        incoming_modules,
      });
      state.failure_cache.insert(*module_id, problem.clone());
      return Some(problem);
    }

    let non_esm_modules = origins
      .iter()
      .filter_map(|incoming_module| {
        incoming_module
          .has_non_esm_connection
          .then_some(incoming_module.module_identifier)
      })
      .collect::<Vec<_>>();

    if !non_esm_modules.is_empty() {
      let reuse =
        ConnectionActivityReuse::new(cached.runtime(context.shared_runtime), Some(runtime));
      let problem = {
        let modules = non_esm_modules
          .iter()
          .map(|origin_module| {
            let names = incomings
              .from_modules
              .get(origin_module)
              .expect("should have incoming connections")
              .iter()
              .filter(|connection| {
                !connection.is_esm
                  && connection.is_active(&reuse, module_graph, runtime, &module_graph_artifacts)
              })
              .map(|item| {
                let dep = module_graph.dependency_by_id(&item.dependency_id);
                dep.dependency_type().as_str()
              })
              .collect::<Vec<_>>();
            (*origin_module, names)
          })
          .collect::<Vec<_>>();

        Warning::problem(ConcatenationProblem::UnsupportedSyntax {
          module: *module_id,
          modules,
        })
      };
      state.statistics.incorrect_module_dependency += 1;
      state.failure_cache.insert(*module_id, problem.clone());
      return Some(problem);
    }

    let backup = if rollback_on_failure {
      Some(config.snapshot())
    } else {
      None
    };

    config.add(*module_id);

    for origin_module in origins
      .iter()
      .map(|incoming_module| &incoming_module.module_identifier)
    {
      if let Some(problem) = Self::try_to_add(context, state, config, origin_module, false) {
        if let Some(backup) = &backup {
          config.rollback(*backup);
        }
        state.statistics.importer_failed += 1;
        state.failure_cache.insert(*module_id, problem.clone());
        return Some(problem);
      }
    }

    let imports = Self::get_imports(
      module_graph,
      &module_graph_artifacts,
      *module_id,
      Some(runtime),
      context.shared_runtime,
      state.imports_cache,
      module_cache,
    );
    for &imp in as_slice(&imports) {
      state.candidates.insert(imp);
    }
    state.statistics.added += 1;
    None
  }

  fn optimize_chunk_modules_impl(&self, compilation: &mut Compilation) {
    let logger = compilation.get_logger("rspack.ModuleConcatenationPlugin");

    let start = logger.time("select relevant modules");
    let module_graph = compilation.get_module_graph();

    // filter modules that can be root
    let modules: Vec<_> = module_graph
      .module_graph_modules()
      .map(|(k, _)| *k)
      .collect();
    let safe_unknown_empty_commonjs_modules = get_unknown_empty_commonjs_candidates(
      &modules,
      module_graph,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &compilation.exports_info_artifact,
    );
    let ignorable_dynamic_star_export_dependencies = get_ignorable_dynamic_star_export_dependencies(
      module_graph,
      &compilation.module_graph_cache_artifact,
      &safe_unknown_empty_commonjs_modules,
      &compilation.exports_info_artifact,
    );
    // Most builds have no module that needs this, so it is only computed on first use.
    let modules_with_runtime_star_reexports = OnceLock::new();
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let res: Vec<_> = modules
      .into_par_iter()
      .map(|module_id| {
        let reject = |reason| (module_id, ModuleSelection::rejected(reason));
        let m = module_graph
          .module_by_identifier(&module_id)
          .expect("should have module");
        let can_concatenate_unknown_empty_commonjs =
          safe_unknown_empty_commonjs_modules.contains(&module_id);

        // Custom generators retain their own bailout checks; this exception belongs to JS only.
        let bailout = if can_concatenate_unknown_empty_commonjs
          && let Some(generator) = m.downcast_ref::<NormalModule>().and_then(|module| {
            module
              .parser_and_generator()
              .as_any()
              .downcast_ref::<JavaScriptParserAndGenerator>()
          }) {
          generator.concatenation_bailout_reason(m.as_ref(), true)
        } else {
          m.get_concatenation_bailout_reason(module_graph, chunk_graph)
        };
        if let Some(reason) = bailout {
          return reject(reason);
        }
        if ModuleGraph::is_async(&compilation.async_modules_artifact, &module_id) {
          return reject(ConcatenationBailout::Async);
        }
        if !m.build_info().strict {
          return reject(ConcatenationBailout::NotStrict);
        }
        if chunk_graph.get_number_of_module_chunks(module_id) == 0 {
          return reject(ConcatenationBailout::NoChunks);
        }

        let relevant_exports = compilation
          .exports_info_artifact
          .get_exports_info_data(&module_id)
          .get_relevant_exports(None);
        let mut unresolved = Vec::new();
        let mut dynamic = Vec::new();
        let mut has_runtime_star_reexports = false;
        // Code generation omits missing star exports from the validated empty targets.
        for export_info in relevant_exports {
          if export_info.is_reexport()
            && !matches!(
              get_target(
                export_info,
                module_graph,
                &compilation.exports_info_artifact,
                &|_| true,
              ),
              Some(GetTargetResult::Target(_))
            )
            && !is_export_info_from_dependencies(
              export_info,
              &ignorable_dynamic_star_export_dependencies,
            )
          {
            unresolved.push(export_info.id());
          } else if unresolved.is_empty()
            && !matches!(export_info.provided(), Some(ExportProvided::Provided))
            && !is_export_info_from_dependencies(
              export_info,
              &ignorable_dynamic_star_export_dependencies,
            )
          {
            // Concatenation code generation builds the namespace object of an inner module from
            // static names, so names that only exist at runtime need a standalone module.
            if export_info.name().is_none()
              && !m.build_info().all_star_exports.is_empty()
              && modules_with_runtime_star_reexports
                .get_or_init(|| {
                  get_modules_with_runtime_star_reexports(
                    module_graph,
                    &compilation.exports_info_artifact,
                    &safe_unknown_empty_commonjs_modules,
                  )
                })
                .contains(&module_id)
            {
              has_runtime_star_reexports = true;
            }
            dynamic.push(export_info.id());
          }
        }

        if !unresolved.is_empty() {
          return reject(ConcatenationBailout::UnresolvedReexports(unresolved));
        }

        // Unknown CommonJS exports cannot provide the root's export surface.
        let can_be_root = !can_concatenate_unknown_empty_commonjs && dynamic.is_empty();
        let entry = chunk_graph.is_entry_module(&module_id);
        let deferred = compilation.options.experiments.defer_import
          && module_graph.is_deferred(&compilation.imported_by_defer_modules_artifact, &module_id);
        let selection = ModuleSelection {
          can_be_root,
          can_be_inner: !entry && !deferred && !has_runtime_star_reexports,
          reason: (!dynamic.is_empty()).then_some(ConcatenationBailout::DynamicExports(dynamic)),
          entry,
          deferred,
        };
        (module_id, selection)
      })
      .collect();

    let module_graph = compilation.get_module_graph_mut();

    let (root_count, inner_count) =
      res
        .iter()
        .fold((0usize, 0usize), |(roots, inners), (_, selection)| {
          (
            roots + usize::from(selection.can_be_root),
            inners + usize::from(selection.can_be_inner),
          )
        });
    let mut relevant_modules = Vec::with_capacity(root_count);
    let mut possible_inners =
      IdentifierSet::with_capacity_and_hasher(inner_count, Default::default());
    let mut cache_modules = Vec::with_capacity(res.len());
    for (module_id, selection) in res {
      if selection.can_be_root || selection.can_be_inner {
        cache_modules.push(module_id);
      }
      if selection.can_be_root {
        relevant_modules.push(module_id);
      }
      if selection.can_be_inner {
        possible_inners.insert(module_id);
      }
      selection.record_bailouts(module_graph, module_id);
    }

    let module_graph = compilation.get_module_graph();
    logger.time_end(start);
    let mut relevant_len_buffer = itoa::Buffer::new();
    let relevant_len_str = relevant_len_buffer.format(relevant_modules.len());
    let mut possible_len_buffer = itoa::Buffer::new();
    let possible_len_str = possible_len_buffer.format(possible_inners.len());
    logger.debug(format!(
      "{relevant_len_str} potential root modules, {possible_len_str} potential inner modules",
    ));

    let start = logger.time("sort relevant modules");
    relevant_modules.sort_by_cached_key(|module| module_graph.get_depth(module));

    logger.time_end(start);
    let mut statistics = Statistics::default();
    let mut stats_candidates = 0;
    let mut stats_size_sum = 0;
    let mut stats_empty_configurations = 0;
    let mut empty_config_warnings = Vec::new();

    let start = logger.time("find modules to concatenate");
    let mut concat_configurations: Vec<ConcatConfiguration> = Vec::new();
    let mut used_as_inner: IdentifierSet = IdentifierSet::default();
    let mut root_search_scratch = RootSearchScratch::default();

    let module_graph = compilation.get_module_graph();
    let module_graph_cache = &compilation.module_graph_cache_artifact;
    let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
    let chunk_by_ukey = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
    // Each eligible module belongs to at least one chunk. Only count memberships
    // when the module count alone can't justify scanning all chunks.
    let chunk_count = chunk_by_ukey.len();
    let scan_chunks = cache_modules.len() >= chunk_count || {
      let mut remaining = chunk_count;
      cache_modules.iter().any(|&module_id| {
        remaining = remaining.saturating_sub(chunk_graph.get_number_of_module_chunks(module_id));
        remaining == 0
      })
    };
    // If all chunks have the same singleton runtime, each module's union
    // would produce that same runtime.
    let shared_runtime = if scan_chunks {
      let mut chunk_runtimes = chunk_by_ukey.values().map(|chunk| chunk.runtime());
      chunk_runtimes.next().filter(|first| {
        first.len() == 1 && chunk_runtimes.all(|runtime| runtime.len() == 1 && runtime == *first)
      })
    } else {
      None
    };
    let modules_without_runtime_cache_entries = cache_modules
      .into_par_iter()
      .map(|module_id| {
        let exports_info = compilation
          .exports_info_artifact
          .get_exports_info_data(&module_id);
        let has_known_export_names = matches!(
          exports_info.other_exports_info().provided(),
          Some(ExportProvided::NotProvided)
        );
        let module = module_graph
          .module_by_identifier(&module_id)
          .expect("should have module");
        let chunks = Arc::new(chunk_graph.get_module_chunks(module_id).clone());
        let module_runtime = shared_runtime.is_none().then(|| {
          let runtimes = chunks
            .iter()
            .map(|chunk| chunk_by_ukey.expect_get(chunk).runtime());
          // A single runtime has no iteration order to reconstruct.
          if chunks.len() == 1
            && let Some(runtime) = runtimes.clone().next()
            && runtime.len() == 1
          {
            runtime.clone()
          } else {
            RuntimeSpec::from_runtimes(runtimes)
          }
        });
        let runtime = shared_runtime
          .or(module_runtime.as_ref())
          .expect("should have a module runtime");

        let connections = module
          .get_dependencies()
          .iter()
          .filter_map(|dep| {
            if !is_esm_dep_like(dep.as_ref()) {
              return None;
            }
            let con = module_graph.connection_by_dependency_id(dep.id())?;
            let can_concatenate = has_known_export_names
              // Empty star targets can join even when usage observes the whole namespace.
              || ignorable_dynamic_star_export_dependencies.contains(dep.id())
              || dep
                .as_module_dependency()
                .expect("should be module dep")
                .get_referenced_exports(
                  module_graph,
                  module_graph_cache,
                  &compilation.exports_info_artifact,
                  None,
                )
                .iter()
                .all(|item| !item.name.is_empty());

            Some(CachedOutgoingConnection {
              connection_id: con.id,
              module_identifier: *con.module_identifier(),
              can_concatenate,
              active: con.is_target_active(
                module_graph,
                Some(runtime),
                module_graph_cache,
                &compilation
                  .build_module_graph_artifact
                  .side_effects_state_artifact,
                &compilation.exports_info_artifact,
              ),
            })
          })
          .collect::<Vec<_>>();

        let incoming_connection_ids = module_graph
          .module_graph_module_by_identifier(&module_id)
          .expect("should have mgm")
          .incoming_connections();
        // Most imports contribute two connections, but many specifiers can share one origin.
        let estimated_origins = incoming_connection_ids.len().div_ceil(2).min(8);
        let mut incomings = IncomingConnections {
          from_non_modules: Vec::new(),
          from_modules: IdentifierMap::with_capacity_and_hasher(
            estimated_origins,
            Default::default(),
          ),
        };
        for connection_id in incoming_connection_ids {
          let connection = module_graph
            .connection_by_id(connection_id)
            .expect("should have connection");
          let origin_module = connection.original_module_identifier;
          let connection = CachedIncomingConnection::new(
            connection,
            runtime,
            module_graph,
            module_graph_cache,
            &compilation
              .build_module_graph_artifact
              .side_effects_state_artifact,
            &compilation.exports_info_artifact,
          );
          if let Some(origin_module) = origin_module {
            incomings
              .from_modules
              .entry(origin_module)
              .or_default()
              .push(connection);
          } else {
            incomings.from_non_modules.push(connection);
          }
        }
        (
          module_id,
          NoRuntimeModuleCache {
            module_runtime,
            chunks,
            named_chunks: OnceLock::new(),
            connections,
            incomings,
          },
        )
      })
      .collect::<Vec<_>>();
    let mut modules_without_runtime_cache = IdentifierMap::with_capacity_and_hasher(
      modules_without_runtime_cache_entries.len(),
      Default::default(),
    );
    modules_without_runtime_cache.extend(modules_without_runtime_cache_entries);
    let cache_capacity = modules_without_runtime_cache.len();
    let mut imports_cache =
      RuntimeIdentifierCache::<SharedSlice<ModuleIdentifier>>::with_capacity(cache_capacity);
    // Incoming activity depends on runtime, while chunk compatibility remains root-specific.
    let mut incoming_modules_cache = RuntimeIdentifierCache::with_capacity(cache_capacity);
    for current_root in relevant_modules.iter() {
      if used_as_inner.contains(current_root) {
        continue;
      }

      let root_cache = modules_without_runtime_cache
        .get(current_root)
        .expect("should have module");
      let runtime = root_cache.runtime(shared_runtime);
      let root_chunks = &root_cache.chunks;
      let module_graph = compilation.get_module_graph();
      let module_graph_cache = &compilation.module_graph_cache_artifact;
      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data(current_root);
      let filtered_runtime = filter_runtime(Some(runtime), |r| exports_info.is_module_used(r));
      let active_runtime = match filtered_runtime {
        RuntimeCondition::Boolean(true) => Some(runtime.clone()),
        RuntimeCondition::Boolean(false) => None,
        RuntimeCondition::Spec(spec) => Some(spec),
      };

      let mut current_configuration = ConcatConfiguration::new(*current_root, active_runtime);

      root_search_scratch.reset();
      let RootSearchScratch {
        failure_cache,
        candidates_visited,
        candidates,
        import_candidates,
      } = &mut root_search_scratch;
      let imports = {
        let module_graph_artifacts = ModuleGraphArtifacts {
          mg_cache: module_graph_cache,
          side_effects_state_artifact: &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          exports_info_artifact: &compilation.exports_info_artifact,
        };

        Self::get_imports(
          module_graph,
          &module_graph_artifacts,
          *current_root,
          current_configuration.runtime.as_ref(),
          shared_runtime,
          &mut imports_cache,
          &modules_without_runtime_cache,
        )
      };
      for &import in as_slice(&imports) {
        candidates.push_back(import);
      }

      let search_context = ConcatenationSearchContext {
        compilation,
        root_chunks,
        runtime,
        shared_runtime,
        possible_modules: &possible_inners,
        module_cache: &modules_without_runtime_cache,
      };
      while let Some(imp) = candidates.pop_front() {
        if !candidates_visited.insert(imp) {
          continue;
        }
        import_candidates.clear();
        let result = {
          let mut search_state = ConcatenationSearchState {
            candidates: import_candidates,
            failure_cache,
            incoming_modules_cache: &mut incoming_modules_cache,
            statistics: &mut statistics,
            imports_cache: &mut imports_cache,
          };
          Self::try_to_add(
            &search_context,
            &mut search_state,
            &mut current_configuration,
            &imp,
            true,
          )
        };
        match result {
          Some(problem) => {
            current_configuration.add_warning(imp, problem);
          }
          _ => {
            import_candidates.iter().for_each(|c: &ModuleIdentifier| {
              candidates.push_back(*c);
            });
          }
        }
      }
      stats_candidates += candidates.len();
      if !current_configuration.is_empty() {
        let modules = current_configuration.get_modules();
        // The code-generation exception applies only to leaves whose wrappers are actually
        // removed. If a required empty target could not join this group, keep the original root.
        if !ignorable_dynamic_star_export_dependencies.is_empty()
          && modules.iter().any(|module| {
            module_graph
              .module_by_identifier(module)
              .expect("should have module")
              .build_info()
              .all_star_exports
              .iter()
              .any(|dependency| {
                ignorable_dynamic_star_export_dependencies.contains(dependency)
                  && module_graph
                    .module_identifier_by_dependency_id(dependency)
                    .is_none_or(|target| !modules.contains(target))
              })
          })
        {
          stats_empty_configurations += 1;
          empty_config_warnings.push((
            current_configuration.root_module,
            current_configuration.into_warnings_sorted(),
          ));
          continue;
        }
        stats_size_sum += modules.len();
        let root_module = current_configuration.root_module;

        modules.iter().for_each(|module| {
          if *module != root_module {
            used_as_inner.insert(*module);
          }
        });
        concat_configurations.push(current_configuration);
      } else {
        stats_empty_configurations += 1;
        empty_config_warnings.push((*current_root, current_configuration.into_warnings_sorted()));
      }
    }
    logger.time_end(start);

    rayon::spawn(move || drop(modules_without_runtime_cache));

    if !concat_configurations.is_empty() {
      let mut concat_len_buffer = itoa::Buffer::new();
      let concat_len_str = concat_len_buffer.format(concat_configurations.len());
      let mut avg_size_buffer = itoa::Buffer::new();
      let avg_size_str = avg_size_buffer.format(stats_size_sum / concat_configurations.len());
      let mut empty_configs_buffer = itoa::Buffer::new();
      let empty_configs_str = empty_configs_buffer.format(stats_empty_configurations);
      logger.debug(format!(
        "{concat_len_str} successful concat configurations (avg size: {avg_size_str}), {empty_configs_str} bailed out completely"
      ));
    }

    let mut candidates_buffer = itoa::Buffer::new();
    let candidates_str = candidates_buffer.format(stats_candidates);
    let mut cached_buffer = itoa::Buffer::new();
    let cached_str = cached_buffer.format(statistics.cached);
    let mut already_in_config_buffer = itoa::Buffer::new();
    let already_in_config_str = already_in_config_buffer.format(statistics.already_in_config);
    let mut invalid_module_buffer = itoa::Buffer::new();
    let invalid_module_str = invalid_module_buffer.format(statistics.invalid_module);
    let mut incorrect_chunks_buffer = itoa::Buffer::new();
    let incorrect_chunks_str = incorrect_chunks_buffer.format(statistics.incorrect_chunks);
    let mut incorrect_dependency_buffer = itoa::Buffer::new();
    let incorrect_dependency_str =
      incorrect_dependency_buffer.format(statistics.incorrect_dependency);
    let mut incorrect_chunks_of_importer_buffer = itoa::Buffer::new();
    let incorrect_chunks_of_importer_str =
      incorrect_chunks_of_importer_buffer.format(statistics.incorrect_chunks_of_importer);
    let mut incorrect_module_dependency_buffer = itoa::Buffer::new();
    let incorrect_module_dependency_str =
      incorrect_module_dependency_buffer.format(statistics.incorrect_module_dependency);
    let mut incorrect_runtime_condition_buffer = itoa::Buffer::new();
    let incorrect_runtime_condition_str =
      incorrect_runtime_condition_buffer.format(statistics.incorrect_runtime_condition);
    let mut importer_failed_buffer = itoa::Buffer::new();
    let importer_failed_str = importer_failed_buffer.format(statistics.importer_failed);
    let mut added_buffer = itoa::Buffer::new();
    let added_str = added_buffer.format(statistics.added);
    logger.debug(format!(
        "{candidates_str} candidates were considered for adding ({cached_str} cached failure, {already_in_config_str} already in config, {invalid_module_str} invalid module, {incorrect_chunks_str} incorrect chunks, {incorrect_dependency_str} incorrect dependency, {incorrect_chunks_of_importer_str} incorrect chunks of importer, {incorrect_module_dependency_str} incorrect module dependency, {incorrect_runtime_condition_str} incorrect runtime condition, {importer_failed_str} importer failed, {added_str} added)"
    ));

    // Copy from  https://github.com/webpack/webpack/blob/1f99ad6367f2b8a6ef17cce0e058f7a67fb7db18/lib/optimize/ModuleConcatenationPlugin.js#L368-L371
    // HACK: Sort configurations by length and start with the longest one
    // to get the biggest groups possible. Used modules are marked with usedModules
    // TODO(from webpack): Allow reusing existing configuration while trying to add dependencies.
    // This would improve performance. O(n^2) -> O(n)
    let start = logger.time("sort concat configurations");
    concat_configurations.sort_by_key(|b| std::cmp::Reverse(b.modules.len()));
    logger.time_end(start);

    let mut used_modules = IdentifierSet::default();
    let mut batch = vec![];

    for config in concat_configurations {
      if used_modules.contains(&config.root_module) {
        continue;
      }
      let modules_set = config.get_modules();
      used_modules.extend(modules_set.iter().copied());
      batch.push(config);
    }

    let module_graph = compilation.get_module_graph();
    let module_static_cache = &compilation.module_static_cache;
    let compilation_context = &compilation.options.context;
    used_modules.into_par_iter().for_each(|module_id| {
      ensure_cached_readable_identifier(
        &module_id,
        module_graph,
        module_static_cache,
        compilation_context,
      );
    });

    let module_graph = compilation.get_module_graph_mut();
    for (root, warnings) in empty_config_warnings {
      module_graph.get_optimization_bailout_mut(&root).extend(
        warnings
          .into_iter()
          .map(|(module, reason)| OptimizationBailoutItem::Deferred { module, reason }),
      );
    }

    // Prepare against the original graph before redirecting any connections.
    let prepared = batch
      .into_par_iter()
      .map(|config| prepare_group(compilation, config))
      .collect::<Vec<_>>();

    integrate_groups(compilation, prepared);
  }
}

#[plugin_hook(CompilationOptimizeChunkModules for ModuleConcatenationPlugin)]
async fn optimize_chunk_modules(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  if let Some(diagnostic) = compilation.incremental.disable_passes(
    IncrementalPasses::MODULES_HASHES
    | IncrementalPasses::MODULE_IDS
    | IncrementalPasses::CHUNK_IDS
    | IncrementalPasses::CHUNKS_RUNTIME_REQUIREMENTS
    | IncrementalPasses::CHUNKS_HASHES,
    "ModuleConcatenationPlugin (optimization.concatenateModules = true)",
    "it requires calculating the modules that can be concatenated based on all the modules, which is a global effect",
  ) && let Some(diagnostic) = diagnostic {
      compilation.push_diagnostic(diagnostic);
  }

  self.optimize_chunk_modules_impl(compilation);

  Ok(None)
}

impl Plugin for ModuleConcatenationPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_chunk_modules::new(self));
    Ok(())
  }
}

#[derive(Debug, Default)]
struct Statistics {
  cached: u32,
  already_in_config: u32,
  invalid_module: u32,
  incorrect_chunks: u32,
  incorrect_dependency: u32,
  incorrect_module_dependency: u32,
  incorrect_chunks_of_importer: u32,
  incorrect_runtime_condition: u32,
  importer_failed: u32,
  added: u32,
}

#[derive(Debug, Default)]
struct IncomingConnections {
  from_non_modules: Vec<CachedIncomingConnection>,
  // An ESM import commonly has a side-effect connection and a specifier connection.
  from_modules: IdentifierMap<SmallVec<[CachedIncomingConnection; 2]>>,
}

enum IncomingModulesCacheEntry {
  Modules(CachedIncomingModules),
  RuntimeDependent(RuntimeDependentBailout),
}

#[derive(Clone)]
struct RuntimeDependentBailout {
  expected_runtime: Arc<RuntimeSpec>,
  modules: SharedSlice<(ModuleIdentifier, RuntimeCondition)>,
}

impl RuntimeDependentBailout {
  fn warning(&self, module: ModuleIdentifier) -> Arc<Warning> {
    Warning::problem(ConcatenationProblem::RuntimeDependent {
      module,
      expected_runtime: Arc::clone(&self.expected_runtime),
      modules: self.modules.clone(),
    })
  }
}

type CachedIncomingModules = SharedSlice<CachedIncomingModule>;

#[derive(Debug)]
struct CachedIncomingModule {
  module_identifier: ModuleIdentifier,
  has_non_esm_connection: bool,
  chunks: Option<Arc<SsoHashSet<ChunkUkey>>>,
}

impl CachedIncomingModule {
  fn misses_root_chunks(&self, root: &SsoHashSet<ChunkUkey>) -> bool {
    self.chunks.as_ref().is_some_and(|set| !root.is_subset(set))
  }
}

// All connections of a module share the same runtime comparison. An active connection
// stays active in a superset, and an inactive one stays inactive in a subset.
struct ConnectionActivityReuse {
  active: bool,
  inactive: bool,
}

impl ConnectionActivityReuse {
  fn new(cached: &RuntimeSpec, runtime: Option<&RuntimeSpec>) -> Self {
    match runtime {
      None => Self {
        active: false,
        inactive: false,
      },
      Some(runtime) if runtime == cached => Self {
        active: true,
        inactive: true,
      },
      Some(runtime) => Self {
        active: cached.is_subset(runtime),
        inactive: cached.is_superset(runtime),
      },
    }
  }

  fn can_reuse(&self, active: bool) -> bool {
    if active { self.active } else { self.inactive }
  }
}

#[derive(Debug)]
struct CachedOutgoingConnection {
  connection_id: ModuleGraphConnectionId,
  module_identifier: ModuleIdentifier,
  can_concatenate: bool,
  active: bool,
}

#[derive(Debug)]
struct CachedIncomingConnection {
  connection_id: ModuleGraphConnectionId,
  dependency_id: DependencyId,
  active: bool,
  is_esm: bool,
}

impl CachedIncomingConnection {
  fn new(
    connection: &ModuleGraphConnection,
    runtime: &RuntimeSpec,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> Self {
    let dep = module_graph.dependency_by_id(&connection.dependency_id);
    Self {
      connection_id: connection.id,
      dependency_id: connection.dependency_id,
      active: connection.is_active(
        module_graph,
        Some(runtime),
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      ),
      is_esm: is_esm_dep_like(dep),
    }
  }

  #[inline]
  fn is_active(
    &self,
    reuse: &ConnectionActivityReuse,
    mg: &ModuleGraph,
    runtime: &RuntimeSpec,
    artifacts: &ModuleGraphArtifacts,
  ) -> bool {
    if reuse.can_reuse(self.active) {
      return self.active;
    }
    mg.connection_by_id(&self.connection_id)
      .expect("should have connection")
      .is_active(
        mg,
        Some(runtime),
        artifacts.mg_cache,
        artifacts.side_effects_state_artifact,
        artifacts.exports_info_artifact,
      )
  }
}

#[derive(Debug)]
pub struct NoRuntimeModuleCache {
  // The shared singleton is borrowed only by the search, not by the cache that
  // is dropped on a Rayon worker after the search.
  module_runtime: Option<RuntimeSpec>,
  chunks: Arc<SsoHashSet<ChunkUkey>>,
  named_chunks: OnceLock<Arc<NamedChunks>>,
  connections: Vec<CachedOutgoingConnection>,
  incomings: IncomingConnections,
}

impl NoRuntimeModuleCache {
  fn runtime<'a>(&'a self, shared_runtime: Option<&'a RuntimeSpec>) -> &'a RuntimeSpec {
    shared_runtime
      .or(self.module_runtime.as_ref())
      .expect("should have a module runtime")
  }

  fn named_chunks(&self, compilation: &Compilation) -> Arc<NamedChunks> {
    Arc::clone(self.named_chunks.get_or_init(|| {
      let chunks = &compilation.build_chunk_graph_artifact.chunk_by_ukey;
      Arc::new(
        self
          .chunks
          .iter()
          .map(|key| (*key, chunks.expect_get(key).name().map(Into::into)))
          .collect(),
      )
    }))
  }
}

fn create_concatenated_module(
  compilation: &Compilation,
  config: &mut ConcatConfiguration,
) -> BoxModule {
  let module_graph = compilation.get_module_graph();
  let root_module_id = config.root_module;
  let modules_set = &config.modules;

  let root_module = module_graph
    .module_by_identifier(&root_module_id)
    .expect("should have module");

  let root_module_ctxt = RootModuleContext {
    id: root_module_id,
    readable_identifier: get_cached_readable_identifier(
      &root_module_id,
      module_graph,
      &compilation.module_static_cache,
      &compilation.options.context,
    ),
    name_for_condition: root_module.name_for_condition().map(Into::into),
    lib_indent: root_module
      .lib_ident(LibIdentOptions {
        context: compilation.options.context.as_str(),
      })
      .map(|id| id.to_string()),
    layer: root_module.get_layer().cloned(),
    resolve_options: root_module.get_resolve_options(&compilation.options.module),
    context: Some(compilation.options.context.clone()),
    side_effect_connection_state: root_module.get_side_effects_connection_state(
      module_graph,
      &compilation.module_graph_cache_artifact,
      &compilation
        .build_module_graph_artifact
        .side_effects_state_artifact,
      &mut SsoHashSet::default(),
      &mut IdentifierMap::default(),
    ),
    factory_meta: root_module.factory_meta().into(),
  };
  ConcatenatedModule::create_and_build(
    root_module_ctxt,
    modules_set,
    Some(rspack_hash::HashFunction::Xxhash64),
    config.runtime.take(),
    compilation,
  )
}

struct PreparedGroup {
  module: BoxModule,
  inner_outgoing: Vec<ModuleGraphConnectionId>,
  root_connections: RootConnectionMove,
  chunks: ChunkUpdate,
}

struct RootConnectionMove {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  outgoing: SmallVec<[ModuleGraphConnectionId; 2]>,
  incoming: SmallVec<[ModuleGraphConnectionId; 2]>,
}

struct ChunkUpdate {
  root: ModuleIdentifier,
  replacement: ModuleIdentifier,
  members: IdentifierIndexSet,
  non_js: IdentifierMap<HashSet<SourceType>>,
}

fn prepare_group(compilation: &Compilation, mut config: ConcatConfiguration) -> PreparedGroup {
  let module = create_concatenated_module(compilation, &mut config);
  let graph = compilation.get_module_graph();
  let replacement = module.identifier();
  let inner_outgoing = inner_connections_to_copy(graph, &config);
  let root_connections = root_connections_to_move(graph, &config, replacement);

  // Source types can depend on incoming connections. Capture each member's
  // defaults once, while the original graph is still intact.
  let mut non_js = IdentifierMap::default();
  for &id in &config.modules {
    let member = graph.module_by_identifier(&id).expect("should have module");
    let sources = member.source_types(graph);
    if sources != [SourceType::JavaScript] {
      non_js.insert(
        id,
        sources
          .iter()
          .copied()
          .filter(|ty| *ty != SourceType::JavaScript)
          .collect(),
      );
    }
  }
  PreparedGroup {
    module,
    inner_outgoing,
    root_connections,
    chunks: ChunkUpdate {
      root: config.root_module,
      replacement,
      members: config.modules,
      non_js,
    },
  }
}

fn integrate_groups(compilation: &mut Compilation, prepared: Vec<PreparedGroup>) {
  if prepared.is_empty() {
    return;
  }
  let mut copies = Vec::new();
  let mut moves = Vec::with_capacity(prepared.len());
  let mut chunks = Vec::with_capacity(prepared.len());
  for group in prepared {
    let replacement = group.module.identifier();
    compilation
      .get_module_graph_mut()
      .add_module_graph_module(ModuleGraphModule::new(replacement));
    ModuleGraph::clone_module_attributes(compilation, &group.chunks.root, &replacement);
    compilation
      .get_module_graph_mut()
      .add_module(group.module.finish());
    if !group.inner_outgoing.is_empty() {
      copies.push((replacement, group.inner_outgoing));
    }
    moves.push(group.root_connections);
    chunks.push(group.chunks);
  }

  // All replacements are registered. Each branch now writes to only one
  // graph, in the original group order.
  let chunk_graph = &mut compilation.build_chunk_graph_artifact.chunk_graph;
  let module_graph = compilation
    .build_module_graph_artifact
    .get_module_graph_mut();
  rayon::join(
    || {
      for update in chunks {
        update.apply(chunk_graph);
      }
    },
    || {
      module_graph.batch_set_connections_original_module(
        moves
          .iter()
          .flat_map(|m| m.outgoing.iter().map(move |&id| (id, m.replacement))),
      );
      module_graph.batch_set_connections_module(
        moves
          .iter()
          .flat_map(|m| m.incoming.iter().map(move |&id| (id, m.replacement))),
      );
      module_graph.batch_move_connections(
        moves
          .iter()
          .map(|m| (m.root, m.replacement, &m.outgoing, &m.incoming)),
      );
      // Copies must point at the final targets, including other replaced roots.
      module_graph.copy_connections_for_groups(copies);
    },
  );
}

impl ChunkUpdate {
  fn apply(self, graph: &mut ChunkGraph) {
    let keys = graph.get_module_chunks(self.root).clone();
    for id in self.members {
      if id == self.root {
        continue;
      }
      let defaults = self.non_js.get(&id);
      for &key in &keys {
        if let Some(types) = Self::remaining_sources(graph, &key, id, defaults) {
          graph.set_chunk_modules_source_types(&key, id, types);
        } else {
          graph.disconnect_chunk_and_module(&key, id);
        }
      }
    }

    graph.replace_module(&self.root, &self.replacement);
    // The replacement only emits JS. Keep the original root for assets or CSS.
    if let Some(defaults) = self.non_js.get(&self.root) {
      for &key in &keys {
        if let Some(types) = Self::remaining_sources(graph, &key, self.root, Some(defaults))
          && !types.is_empty()
        {
          graph.set_chunk_modules_source_types(&key, self.root, types);
          graph.connect_chunk_and_module(key, self.root);
        }
      }
    }
  }

  fn remaining_sources(
    graph: &ChunkGraph,
    key: &ChunkUkey,
    id: ModuleIdentifier,
    defaults: Option<&HashSet<SourceType>>,
  ) -> Option<HashSet<SourceType>> {
    // A chunk may already restrict a module to a subset of its source types.
    match graph.get_chunk_module_source_types_override(key, id) {
      Some(types) if types.len() == 1 && types.contains(&SourceType::JavaScript) => None,
      Some(types) => {
        let mut remaining = types.clone();
        remaining.remove(&SourceType::JavaScript);
        Some(remaining)
      }
      None => defaults.cloned(),
    }
  }
}

// Keep connections from inner modules to the outside. The original inner
// modules can still be used in other chunks, so copy these connections.
fn inner_connections_to_copy(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
) -> Vec<ModuleGraphConnectionId> {
  group
    .modules
    .par_iter()
    .with_min_len(64)
    .filter(|&&id| id != group.root_module)
    .flat_map_iter(|id| {
      graph
        .module_graph_module_by_identifier(id)
        .expect("inner module")
        .outgoing_connections()
        .iter()
        .filter_map(move |key| {
          let edge = graph.connection_by_id(key).expect("outgoing connection");
          let internal = group.modules.contains(edge.module_identifier())
            && is_esm_dep_like(graph.dependency_by_id(&edge.dependency_id));
          (edge.original_module_identifier == Some(*id) && !internal).then_some(*key)
        })
    })
    .collect()
}

// The concatenated module replaces the root in every chunk. Redirect both
// directions of the root's connections, except ESM edges inside the group.
fn root_connections_to_move(
  graph: &ModuleGraph,
  group: &ConcatConfiguration,
  replacement: ModuleIdentifier,
) -> RootConnectionMove {
  let root = graph
    .module_graph_module_by_identifier(&group.root_module)
    .expect("root module");
  let external = |key: &ModuleGraphConnectionId| {
    let edge = graph.connection_by_id(key).expect("root connection");
    let other = if *edge.module_identifier() == group.root_module {
      edge.original_module_identifier
    } else {
      Some(*edge.module_identifier())
    };
    !(other.is_some_and(|id| group.modules.contains(&id))
      && is_esm_dep_like(graph.dependency_by_id(&edge.dependency_id)))
  };
  RootConnectionMove {
    root: group.root_module,
    replacement,
    outgoing: root
      .outgoing_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
    incoming: root
      .incoming_connections()
      .iter()
      .copied()
      .filter(external)
      .collect(),
  }
}
