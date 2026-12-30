use std::{borrow::Cow, cmp::Ordering, sync::Arc};

use rayon::prelude::*;
use rspack_collections::{IdentifierDashMap, IdentifierMap, IdentifierSet};
use rspack_core::{
  BoxRuntimeModule, BuildModuleGraphArtifact, ChunkGraph, ConcatenatedModule, ConcatenationBailout,
  DependenciesBlock, ExportsInfoArtifact, ImportPhase, ModuleGraphCacheArtifact, ModuleId,
  ModuleIdentifier, ModuleIdsArtifact, ModuleRef, ModuleType, OptimizationBailoutItem,
  ProvidedExports, SideEffectsStateArtifact, SourceType, UsedExports,
  build_module_graph::ExecutedRuntimeModule, concatenated_module::is_esm_dep_like,
  rspack_sources::BoxSource,
};
use rspack_intern::Atom;
use rspack_util::sort::SortExt;

use super::{JsStatsOptions, Stats, diagnostics::DiagnosticCounts};

pub(super) struct StatsModule<'a> {
  pub module_type: ModuleType,
  pub layer: Option<Cow<'a, str>>,
  pub identifier: Option<ModuleIdentifier>,
  pub name: Option<Cow<'a, str>>,
  pub name_for_condition: Option<String>,
  pub id: Option<ModuleId>,
  pub chunks: Option<Vec<&'a str>>, // has id after the call of chunkIds hook
  pub size: f64,
  pub sizes: Vec<(SourceType, f64)>,
  pub dependent: Option<bool>,
  /// Issuers from the entry to the immediate issuer, which is the last item.
  pub issuer_path: Option<IssuerPath>,
  pub reason_target: Option<ModuleIdentifier>,
  pub reasons_depend_on_runtime: bool,
  pub assets: Option<Vec<String>>,
  pub modules: Option<Vec<StatsModule<'a>>>,
  pub source: Option<&'a BoxSource>,
  pub orphan: Option<bool>,
  pub provided_exports: Option<Vec<Atom>>,
  pub used_exports: Option<UsedExports>,
  pub optimization_bailout: Option<Vec<Cow<'a, str>>>,
  pub depth: Option<usize>,
  pub pre_order_index: Option<u32>,
  pub post_order_index: Option<u32>,
  pub built: bool,
  pub code_generated: bool,
  pub build_time_executed: bool,
  pub cacheable: Option<bool>,
  pub optional: Option<bool>,
  pub errors: Option<u32>,
  pub warnings: Option<u32>,
}

type IssuerPath = Arc<[ModuleIdentifier]>;

pub(super) struct ModuleCollector<'ctx, 'a> {
  pub(super) stats: &'ctx Stats<'a>,
  // The executor has a separate module graph but shares compilation side effects.
  pub(super) side_effects: &'a SideEffectsStateArtifact,
  pub(super) cache: &'ctx ModuleGraphCacheArtifact,
  pub(super) exports: &'a ExportsInfoArtifact,
  pub(super) build: &'a BuildModuleGraphArtifact,
  ids: &'a ModuleIdsArtifact,
  pub(super) options: &'ctx JsStatsOptions,
  counts: &'ctx IdentifierMap<DiagnosticCounts>,
  issuers: IdentifierDashMap<IssuerPath>,
  executed: bool,
}

impl<'ctx, 'a> ModuleCollector<'ctx, 'a> {
  pub(super) fn new(
    stats: &'ctx Stats<'a>,
    options: &'ctx JsStatsOptions,
    counts: &'ctx IdentifierMap<DiagnosticCounts>,
  ) -> Option<Self> {
    let build = stats.try_build_module_graph_artifact()?;
    Some(Self {
      stats,
      side_effects: &build.side_effects_state_artifact,
      cache: stats.try_module_graph_cache_artifact()?,
      exports: stats.try_exports_info_artifact()?,
      build,
      ids: stats.try_module_ids_artifact()?,
      options,
      counts,
      issuers: IdentifierDashMap::default(),
      executed: false,
    })
  }

  pub(super) fn get_modules(&self) -> Vec<StatsModule<'a>> {
    let module_graph = self.build.get_module_graph();
    let mut concatenated_modules = IdentifierSet::default();
    for (_, m) in module_graph.modules() {
      let Some(m) = m.downcast_ref::<ConcatenatedModule>() else {
        continue;
      };
      concatenated_modules.extend(m.get_modules().iter().map(|inner_module| inner_module.id));
    }

    let mut modules: Vec<_> = module_graph
      .modules_par()
      .map(|(_, module)| {
        self.get_module(
          module,
          concatenated_modules.contains(&module.identifier()),
          None,
        )
      })
      .collect();
    modules.par_extend(
      self
        .stats
        .compilation
        .runtime_modules
        .par_iter()
        .map(|(id, module)| self.get_runtime_module(id, module)),
    );

    if let Some(build) = self.stats.module_executor_make_artifact() {
      let Some(exports) = self.stats.module_executor_exports_info_artifact() else {
        return Vec::new();
      };
      let executor = ModuleCollector {
        build,
        cache: &ModuleGraphCacheArtifact::default(),
        exports,
        issuers: IdentifierDashMap::default(),
        executed: true,
        ..*self
      };
      modules.par_extend(
        build
          .get_module_graph()
          .modules_par()
          .map(|(_, module)| executor.get_module(module, false, None)),
      );
    }
    if let Some(executor) = &self.stats.compilation.module_executor {
      modules.par_extend(
        executor
          .executed_runtime_modules()
          .iter()
          .par_bridge()
          .map(|item| {
            let (id, module) = item.pair();
            self.get_executed_runtime_module(id, module)
          }),
      );
    }
    sort_modules(&mut modules);
    modules
  }

  // Each graph has its own issuer cache. Store only identifiers here: names
  // and IDs are resolved once by the JS snapshot registry at first use.
  fn issuer_path(&self, identifier: ModuleIdentifier) -> IssuerPath {
    let graph = self.build.get_module_graph();
    let Some(issuer) = graph.get_issuer(&identifier) else {
      return Arc::default();
    };
    let key = issuer.identifier();
    if let Some(path) = self.issuers.get(&key) {
      return Arc::clone(path.value());
    }
    let mut suffix = vec![key];
    let mut current = key;
    while let Some(parent) = graph.get_issuer(&current) {
      current = parent.identifier();
      if let Some(prefix) = self.issuers.get(&current) {
        suffix.extend(prefix.iter().rev().copied());
        break;
      }
      suffix.push(current);
    }
    suffix.reverse();
    Arc::clone(
      self
        .issuers
        .entry(key)
        .or_insert_with(|| suffix.into())
        .value(),
    )
  }

  fn chunk_ids(&self, identifier: ModuleIdentifier) -> Vec<&'a str> {
    let graph = self.stats.chunks();
    let mut chunks = graph
      .chunk_graph
      .try_get_module_chunks(&identifier)
      .into_iter()
      .flatten()
      .filter_map(|key| {
        graph
          .chunk_by_ukey
          .expect_get(key)
          .id()
          .map(|id| id.as_str())
      })
      .collect::<Vec<_>>();
    chunks.sort_introsort();
    chunks
  }

  pub(super) fn get_module(
    &self,
    module: &'a ModuleRef,
    concatenated: bool,
    root_modules: Option<&IdentifierSet>,
  ) -> StatsModule<'a> {
    let options = self.options;
    let compilation = self.stats.compilation;
    let module_graph = self.build.get_module_graph();
    let executed = self.executed;
    let identifier = module.identifier();
    let mgm = module_graph
      .module_graph_module_by_identifier(&identifier)
      .unwrap_or_else(|| panic!("Could not find ModuleGraphModule by identifier: {identifier:?}"));

    let built = self.build.built_modules().contains(&identifier);
    let code_generated = compilation.code_generated_modules.contains(&identifier);
    let sizes = module
      .source_types(module_graph)
      .iter()
      .map(|ty| (*ty, module.size(Some(ty))))
      .collect();

    let mut stats = StatsModule::new(
      *module.module_type(),
      module.size(None),
      sizes,
      built,
      code_generated,
      executed,
    );
    stats.layer = module.get_layer().map(|layer| layer.into());
    stats.depth = mgm.depth;
    if stats.built || stats.code_generated || options.cached_modules {
      stats.orphan = Some(
        executed
          || concatenated
          || self
            .stats
            .chunks()
            .chunk_graph
            .get_number_of_module_chunks(identifier)
            == 0,
      );
      stats.dependent = root_modules.map(|roots| !roots.contains(&identifier));
      let counts = self.counts.get(&identifier);
      stats.identifier = Some(identifier);
      stats.name = Some(module.readable_identifier(&compilation.options.context));
      stats.name_for_condition = module.name_for_condition().map(String::from);
      stats.pre_order_index = module_graph.get_pre_order_index(&identifier);
      stats.post_order_index = mgm.post_order_index;
      stats.cacheable = Some(module.build_info().cacheable);
      stats.optional =
        Some(module_graph.is_optional(&identifier, self.cache, self.side_effects, self.exports));
      stats.issuer_path = Some(self.issuer_path(identifier));
      stats.errors = Some(counts.map_or(0, |count| count.errors));
      stats.warnings = Some(counts.map_or(0, |count| count.warnings));
    }

    if options.ids {
      if executed {
        stats.chunks = Some(Vec::new());
      } else {
        stats.id = ChunkGraph::get_module_id(self.ids, identifier).cloned();
        stats.chunks = Some(self.chunk_ids(identifier));
      }
    }
    if options.module_assets && !executed {
      let mut assets: Vec<_> = module.build_info().assets.read().keys().cloned().collect();
      assets.sort_introsort();
      stats.assets = Some(assets);
    }

    if options.reasons && !mgm.incoming_connections().is_empty() {
      stats.reason_target = Some(identifier);
      stats.reasons_depend_on_runtime = mgm.incoming_connections().iter().any(|id| {
        module_graph
          .connection_by_id(id)
          .is_some_and(|connection| connection.conditional)
      });
    }

    let optimization = &compilation.options.optimization;
    let used = options.used_exports && optimization.used_exports.is_enable();
    let provided = options.provided_exports && optimization.provided_exports;
    if !executed && (used || provided) {
      let exports = self.exports.get_exports_info_data(&identifier);
      if used {
        stats.used_exports = Some(exports.get_used_exports(None));
      }
      if provided && let ProvidedExports::ProvidedNames(names) = exports.get_provided_exports() {
        stats.provided_exports = Some(names);
      }
    }

    if options.optimization_bailout {
      let mut messages = mgm
        .optimization_bailout
        .iter()
        .map(|b| b.message(module_graph, compilation))
        .collect();
      if optimization.concatenate_modules && stats.orphan == Some(false) {
        self.append_direct_bailouts(module, &mgm.optimization_bailout, &mut messages);
      }
      stats.optimization_bailout = Some(messages);
    }

    if options.nested_modules
      && let Some(module) = module.downcast_ref::<ConcatenatedModule>()
    {
      let mut modules: Vec<StatsModule> = module
        .get_modules()
        .par_iter()
        .filter_map(|m| module_graph.module_by_identifier(&m.id))
        .map(|module| self.get_module(module, true, root_modules))
        .collect();
      sort_modules(&mut modules);
      stats.modules = Some(modules);
    };

    if options.source {
      stats.source = module.build_result().source.as_ref();
    }

    stats
  }

  // Only ungrouped roots report failed imports. Entry and deferred modules
  // cannot be inner modules, but can still be roots.
  fn append_direct_bailouts(
    &self,
    module: &ModuleRef,
    bailouts: &[OptimizationBailoutItem],
    messages: &mut Vec<Cow<'a, str>>,
  ) {
    // The target's own reason survives graph rewrites. Diagnostics about
    // other importers or chunk placement would need the original graph.
    fn direct_reason(item: &OptimizationBailoutItem) -> Option<&ConcatenationBailout> {
      use rspack_core::ModuleConcatenationBailout::{Eval, ModuleId, ModuleLoaded};

      let OptimizationBailoutItem::Concatenation { reason, .. } = item else {
        return None;
      };
      match reason {
        ConcatenationBailout::NotEsModule
        | ConcatenationBailout::Build(Eval | ModuleId | ModuleLoaded) => Some(reason),
        _ => None,
      }
    }

    if module.downcast_ref::<ConcatenatedModule>().is_some()
      || bailouts.iter().any(|item| {
        matches!(item,
          OptimizationBailoutItem::Concatenation { reason, .. }
          if !matches!(reason, ConcatenationBailout::Entry | ConcatenationBailout::Deferred)
        )
      })
    {
      return;
    }

    let graph = self.build.get_module_graph();
    let chunks = self.stats.chunks();
    let root = module.identifier();
    let mut targets = Vec::new();
    for dep in module.get_dependencies() {
      if !is_esm_dep_like(dep.as_ref()) || dep.get_phase() != ImportPhase::Evaluation {
        continue;
      }
      let Some(edge) = graph.connection_by_dependency_id(dep.id()) else {
        continue;
      };
      let target = *edge.module_identifier();
      if target == root || targets.last().is_some_and(|(id, _)| *id == target) {
        continue;
      }
      let Some(reason) = graph
        .get_optimization_bailout(&target)
        .iter()
        .find_map(direct_reason)
      else {
        continue;
      };
      if chunks
        .chunk_graph
        .get_module_runtimes_iter(root, &chunks.chunk_by_ukey)
        .any(|runtime| {
          edge.is_target_active(
            graph,
            Some(runtime),
            self.cache,
            self.side_effects,
            self.exports,
          )
        })
      {
        targets.push((target, reason));
      }
    }
    // Multiple specifier uses can refer to the same import.
    targets.sort_introsort_by_key(|(id, _)| *id);
    targets.dedup_by_key(|(id, _)| *id);
    messages.extend(targets.into_iter().map(|(id, reason)| {
      Cow::Owned(format!(
        "ModuleConcatenation bailout: Cannot concat with {id}: {}",
        reason.detail(id, self.stats.compilation)
      ))
    }));
  }

  fn runtime_module(
    &self,
    identifier: ModuleIdentifier,
    module_type: ModuleType,
    size: f64,
    executed: bool,
  ) -> StatsModule<'a> {
    let code_generated = self
      .stats
      .compilation
      .code_generated_modules
      .contains(&identifier);
    let mut stats = StatsModule::new(
      module_type,
      size,
      vec![(SourceType::Runtime, size)],
      false,
      code_generated,
      executed,
    );
    if code_generated || self.options.cached_modules {
      stats.optional = Some(false);
      stats.errors = Some(0);
      stats.warnings = Some(0);
    }
    if self.options.ids {
      stats.id = Some("".into());
      stats.chunks = Some(if executed {
        Vec::new()
      } else {
        self.chunk_ids(identifier)
      });
    }
    stats.assets = self.options.module_assets.then(Vec::new);
    stats.used_exports = self.options.used_exports.then_some(UsedExports::Unknown);
    stats.provided_exports = self.options.provided_exports.then(Vec::new);
    stats.optimization_bailout = self.options.optimization_bailout.then(Vec::new);
    stats
  }

  fn get_executed_runtime_module(
    &self,
    identifier: &ModuleIdentifier,
    module: &ExecutedRuntimeModule,
  ) -> StatsModule<'a> {
    let mut stats = self.runtime_module(*identifier, module.module_type, module.size, true);
    if stats.code_generated || self.options.cached_modules {
      stats.identifier = Some(module.identifier);
      stats.name = Some(module.name.clone().into());
      stats
        .name_for_condition
        .clone_from(&module.name_for_condition);
      stats.cacheable = Some(module.cacheable);
      stats.orphan = Some(true);
    }
    stats
  }

  fn get_runtime_module(
    &self,
    identifier: &ModuleIdentifier,
    module: &'a BoxRuntimeModule,
  ) -> StatsModule<'a> {
    let compilation = self.stats.compilation;
    let size = compilation
      .runtime_modules_code_generation_source
      .get(identifier)
      .map_or(0., |source| source.size() as f64);
    let mut stats = self.runtime_module(*identifier, *module.module_type(), size, false);
    stats.layer = module.get_layer().map(|layer| layer.into());
    if stats.code_generated || self.options.cached_modules {
      stats.identifier = Some(module.identifier());
      stats.name = Some(module.readable_identifier(&compilation.options.context));
      stats.name_for_condition = module.name_for_condition().map(String::from);
      stats.cacheable = Some(!(module.full_hash() || module.dependent_hash()));
      stats.orphan = Some(
        self
          .stats
          .chunks()
          .chunk_graph
          .get_number_of_module_chunks(*identifier)
          == 0,
      );
      stats.dependent = Some(false);
    }
    stats
  }
}

impl StatsModule<'_> {
  fn new(
    module_type: ModuleType,
    size: f64,
    sizes: Vec<(SourceType, f64)>,
    built: bool,
    code_generated: bool,
    build_time_executed: bool,
  ) -> Self {
    Self {
      module_type,
      size,
      sizes,
      built,
      code_generated,
      build_time_executed,
      layer: None,
      identifier: None,
      name: None,
      name_for_condition: None,
      id: None,
      chunks: None,
      dependent: None,
      issuer_path: None,
      reason_target: None,
      reasons_depend_on_runtime: false,
      assets: None,
      modules: None,
      source: None,
      orphan: None,
      provided_exports: None,
      used_exports: None,
      optimization_bailout: None,
      depth: None,
      pre_order_index: None,
      post_order_index: None,
      cacheable: None,
      optional: None,
      errors: None,
      warnings: None,
    }
  }
}

pub(super) fn sort_modules(modules: &mut [StatsModule]) {
  modules.sort_by_dyn(&|a, b| {
    // align with MODULES_SORTER
    // https://github.com/webpack/webpack/blob/ab3e93b19ead869727592d09d36f94e649eb9d83/lib/stats/DefaultStatsFactoryPlugin.js#L1546
    if a.depth != b.depth {
      a.depth.cmp(&b.depth)
    } else if a.pre_order_index != b.pre_order_index {
      a.pre_order_index.cmp(&b.pre_order_index)
    } else if let (Some(a_name), Some(b_name)) = (&a.name, &b.name)
      && a_name.len() != b_name.len()
    {
      a_name.len().cmp(&b_name.len())
    } else {
      a.name.cmp(&b.name).then_with(|| {
        let a_runtime = matches!(a.module_type, ModuleType::Runtime);
        let b_runtime = matches!(b.module_type, ModuleType::Runtime);
        a_runtime.cmp(&b_runtime).then_with(|| {
          // Keep runtime instances ordered even when chunk IDs are unavailable.
          if a_runtime {
            a.identifier
              .as_ref()
              .map(|id| id.as_str())
              .cmp(&b.identifier.as_ref().map(|id| id.as_str()))
              .then_with(|| a.chunks.cmp(&b.chunks))
              .then_with(|| a.build_time_executed.cmp(&b.build_time_executed))
              .then_with(|| a.size.total_cmp(&b.size))
          } else {
            Ordering::Equal
          }
        })
      })
    }
  });
}
