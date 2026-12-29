//! Preserve the pre-concatenation graph facts needed by deferred stats messages.
use std::sync::{
  Arc,
  atomic::{AtomicBool, Ordering},
};

use itertools::Itertools;
use rayon::prelude::*;
use rspack_collections::{IdentifierIndexMap, IdentifierIndexSet, IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, ConcatenationBailout, DependenciesBlock, ModuleGraph,
  ModuleGraphConnection, ModuleIdentifier, OptimizationBailoutItem, OptimizationBailoutReason,
  RuntimeSpec, concatenated_module::is_esm_dep_like, get_cached_readable_identifier,
};
use rspack_util::sort::SortExt;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
  ConcatConfiguration, ModuleCandidate, filter_map_batches, for_each_batch, module_runtime,
};

// Candidate reasons stay on the original module. A dynamic export surface
// only blocks the root role. An entry or deferred reason can follow it.
fn inner_module_bailout(
  graph: &ModuleGraph,
  id: ModuleIdentifier,
) -> Option<&ConcatenationBailout> {
  graph
    .get_optimization_bailout(&id)
    .iter()
    .rev()
    .find_map(|item| match item {
      OptimizationBailoutItem::Concatenation { reason, .. }
        if !matches!(reason, ConcatenationBailout::DynamicExports(_)) =>
      {
        Some(reason)
      }
      _ => None,
    })
}

struct UngroupedRootImports {
  root: ModuleIdentifier,
  runtime: RuntimeSpec,
  targets: SmallVec<[ModuleIdentifier; 2]>,
}

// A shared dependency can have thousands of importers. Capture each relevant
// module once before rewiring the graph. Only stats needs per-root explanations.
#[derive(Debug, Default)]
struct ModuleBailoutInfo {
  chunks: SmallVec<[ChunkUkey; 1]>,
  // Fully grouped importers use their own placement and their root's incoming edges.
  group_root: Option<ModuleIdentifier>,
  incoming: Vec<IncomingReference>,
}

#[derive(Debug)]
struct IncomingReference {
  origin: Option<ModuleIdentifier>,
  unsupported: Option<&'static str>,
  // Most edges are active in every runtime. Store a set only for a partial match.
  active_runtimes: Option<Box<RuntimeSpec>>,
}

#[derive(Debug)]
struct BailoutSnapshot {
  facts: IdentifierIndexMap<ModuleBailoutInfo>,
  chunk_names: FxHashMap<ChunkUkey, Option<Box<str>>>,
}

#[derive(Debug)]
struct DeferredRootBailout {
  root: ModuleIdentifier,
  runtime: RuntimeSpec,
  snapshot: triomphe::Arc<BailoutSnapshot>,
}

pub(super) fn record_group_bailouts(
  compilation: &mut Compilation,
  candidates: &[ModuleCandidate],
  groups: &[ConcatConfiguration],
  module_indices: &IdentifierMap<u32>,
) {
  let roots = collect_ungrouped_root_imports(compilation, candidates);
  if roots.is_empty() {
    return;
  }
  let snapshot = triomphe::Arc::new(BailoutSnapshot::capture(
    compilation,
    &roots,
    groups,
    module_indices,
  ));
  let mg = compilation.get_module_graph_mut();
  for UngroupedRootImports {
    root,
    runtime,
    targets,
  } in roots
  {
    let reason: Arc<dyn OptimizationBailoutReason> = Arc::new(DeferredRootBailout {
      root,
      runtime,
      snapshot: triomphe::Arc::clone(&snapshot),
    });
    mg.get_optimization_bailout_mut(&root)
      .extend(
        targets
          .into_iter()
          .map(|module| OptimizationBailoutItem::Deferred {
            module,
            reason: Arc::clone(&reason),
          }),
      );
  }
}

fn is_active(
  compilation: &Compilation,
  edge: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
) -> bool {
  edge.is_target_active(
    compilation.get_module_graph(),
    runtime,
    &compilation.module_graph_cache_artifact,
    &compilation
      .build_module_graph_artifact
      .side_effects_state_artifact,
    &compilation.exports_info_artifact,
  )
}

fn collect_ungrouped_root_imports(
  compilation: &Compilation,
  candidates: &[ModuleCandidate],
) -> Vec<UngroupedRootImports> {
  let mg = compilation.get_module_graph();
  filter_map_batches(candidates, 16, |candidate| {
    let root = candidate.identifier;
    if !candidate.can_be_root || candidate.is_grouped {
      return None;
    }
    let runtime = module_runtime(compilation, root);
    let mut targets = SmallVec::<[_; 2]>::new();
    for dep in mg
      .module_by_identifier(&root)
      .expect("root")
      .get_dependencies()
    {
      if !is_esm_dep_like(dep.as_ref()) {
        continue;
      }
      let Some(edge) = mg.connection_by_dependency_id(dep.id()) else {
        continue;
      };
      let target = *edge.module_identifier();
      // Multiple specifier uses often follow the same side-effect import.
      // Once an edge is active, the target is already present.
      if target != root
        && targets.last() != Some(&target)
        && is_active(compilation, edge, Some(&runtime))
      {
        targets.push(target);
      }
    }
    targets.sort_introsort();
    targets.dedup();
    (!targets.is_empty()).then(|| UngroupedRootImports {
      root,
      runtime: runtime.into_owned(),
      targets,
    })
  })
}

impl BailoutSnapshot {
  fn capture(
    compilation: &Compilation,
    roots: &[UngroupedRootImports],
    groups: &[ConcatConfiguration],
    module_indices: &IdentifierMap<u32>,
  ) -> Self {
    let artifact = &compilation.build_chunk_graph_artifact;
    // Insert direct targets first. The insertion order lets us fill each row
    // once, even when a target is also an importer or a group root.
    let mut facts =
      IdentifierIndexMap::with_capacity_and_hasher(roots.len() * 2, Default::default());
    for root in roots {
      for &id in &root.targets {
        facts.entry(id).or_default();
      }
    }
    let target_count = facts.len();

    // A shared dependency can repeat the same importers across many targets.
    // Filter these in parallel before inserting them into the snapshot. Roots
    // are already known and will be inserted separately.
    let seen: Vec<_> = (0..module_indices.len())
      .map(|_| AtomicBool::new(false))
      .collect();
    for root in roots {
      seen[module_indices[&root.root] as usize].store(true, Ordering::Relaxed);
    }

    // A few high fan-in targets can dominate the scan.
    let min_len = (target_count / rayon::current_num_threads()).clamp(1, 4);
    let origins: Vec<_> = facts
      .par_iter_mut()
      .with_min_len(min_len)
      .fold(Vec::new, |mut origins, (&id, info)| {
        *info = ModuleBailoutInfo::capture(compilation, id, Some(&mut origins));
        origins
      })
      .map(|mut origins| {
        // The flags only suppress duplicate work. Two workers may both keep
        // an ID. The final map deduplicates it along with non-candidates.
        origins.retain(|id| {
          let Some(&index) = module_indices.get(id) else {
            return true;
          };
          let flag = &seen[index as usize];
          if flag.load(Ordering::Relaxed) {
            return false;
          }
          flag.store(true, Ordering::Relaxed);
          true
        });
        origins
      })
      .collect();
    for id in origins
      .into_iter()
      .flatten()
      .chain(roots.iter().map(|r| r.root))
    {
      facts.entry(id).or_default();
    }

    // Only redirect importers. Direct targets need their own incoming edges,
    // and roots added below must not be redirected on a later iteration.
    // Entry-local copies cannot speak for other runtimes.
    let cg = &artifact.chunk_graph;
    let importers = target_count..facts.len();
    for group in groups {
      if group.replacement_chunks.is_some() {
        continue;
      }
      let root = group.root_module;
      let count = cg.get_number_of_module_chunks(root);
      let mut needs_root = false;
      for &id in group.modules.iter().skip(1) {
        if let Some((index, _, row)) = facts.get_full_mut(&id)
          && importers.contains(&index)
          && cg.get_number_of_module_chunks(id) == count
        {
          row.group_root = Some(root);
          needs_root = true;
        }
      }
      if needs_root {
        facts.entry(root).or_default();
      }
    }

    // These rows are cheaper than direct targets, especially for members
    // whose incoming edges are already covered by a group root.
    facts[target_count..]
      .par_iter_mut()
      .with_min_len(32)
      .for_each(|(&id, info)| {
        if info.group_root.is_some() {
          info.chunks.extend(cg.get_module_chunks(id).iter().copied());
        } else {
          *info = ModuleBailoutInfo::capture(compilation, id, None);
        }
      });
    let chunk_names = artifact
      .chunk_by_ukey
      .values()
      .map(|chunk| (chunk.ukey(), chunk.name().map(Into::into)))
      .collect();
    Self { facts, chunk_names }
  }
}

impl ModuleBailoutInfo {
  fn capture(
    compilation: &Compilation,
    id: ModuleIdentifier,
    mut origins: Option<&mut Vec<ModuleIdentifier>>,
  ) -> Self {
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut info = ModuleBailoutInfo::default();
    let Some(chunks) = cg
      .try_get_module_chunks(&id)
      .filter(|chunks| !chunks.is_empty())
    else {
      return info;
    };
    info.chunks.extend(chunks.iter().copied());
    if inner_module_bailout(mg, id).is_some() {
      return info;
    }
    let runtime = module_runtime(compilation, id);

    // Construct the singleton runtime sets once per module, not once per edge.
    let specs = if runtime.len() > 1 {
      runtime
        .iter()
        .map(|&r| RuntimeSpec::from_iter([r]))
        .collect::<Vec<_>>()
    } else {
      vec![]
    };
    // The evaluator for ESM side-effect imports depends only on this target.
    let side_effect_active = std::sync::OnceLock::new();
    // Even inactive origins can explain a different bailout. Record them
    // before filtering connections for direct targets.
    let is_target = origins.is_some();
    let capture = |edge: &ModuleGraphConnection| -> Option<IncomingReference> {
      let origin = edge.original_module_identifier;
      let dep = mg.dependency_by_id(&edge.dependency_id);
      let unsupported = (!is_esm_dep_like(dep)).then(|| dep.dependency_type().as_str());
      if !is_target
        && unsupported.is_none()
        && origin.and_then(|k| inner_module_bailout(mg, k)).is_none()
      {
        return None;
      }
      if runtime.is_empty() || origin.is_some_and(|mid| cg.get_number_of_module_chunks(mid) == 0) {
        return None;
      }
      let invariant = edge.conditional
        && dep
          .downcast_ref::<crate::dependency::ESMImportSideEffectDependency>()
          .is_some();
      let test = |rt: &RuntimeSpec| {
        if invariant {
          *side_effect_active.get_or_init(|| is_active(compilation, edge, Some(rt)))
        } else {
          is_active(compilation, edge, Some(rt))
        }
      };
      let active_runtimes = if runtime.len() == 1 {
        if !test(&runtime)
          || origin.is_some_and(|mid| {
            !cg
              .get_module_runtimes_iter(mid, &artifact.chunk_by_ukey)
              .any(|rt| !rt.is_disjoint(&runtime))
          })
        {
          return None;
        }
        None
      } else {
        let source = origin.map(|mid| module_runtime(compilation, mid));
        let valid =
          |rt: &RuntimeSpec| source.as_ref().is_none_or(|s| !s.is_disjoint(rt)) && test(rt);
        let mut names = SmallVec::<[_; 4]>::new();
        for spec in &specs {
          if valid(spec) {
            names.push(*spec.iter().next().expect("singleton runtime"));
          }
        }
        if names.is_empty() {
          return None;
        }
        if names.len() == specs.len() {
          None
        } else {
          Some(Box::new(RuntimeSpec::from_iter(names)))
        }
      };
      Some(IncomingReference {
        origin,
        unsupported,
        active_runtimes,
      })
    };
    // In a single runtime, another supported reference from the same origin
    // cannot change the reason. Keep unsupported edges (their multiplicity is
    // printed) and partial runtime matches in their original order.
    let redundant = |prev: Option<&IncomingReference>, edge: &ModuleGraphConnection| {
      runtime.len() == 1
        && prev.is_some_and(|prev| {
          prev.unsupported.is_none() && prev.origin == edge.original_module_identifier
        })
        && is_esm_dep_like(mg.dependency_by_id(&edge.dependency_id))
    };
    let collect = |edges: &[&ModuleGraphConnection]| {
      let mut result = Vec::new();
      for &edge in edges {
        if redundant(result.last(), edge) {
          continue;
        }
        if let Some(fact) = capture(edge) {
          result.push(fact);
        }
      }
      result
    };
    let count = mg
      .module_graph_module_by_identifier(&id)
      .map_or(0, |m| m.incoming_connections().len());
    // A single high fan-in target must not serialize the entire snapshot.
    // Preserve edge order because the first applicable reason wins.
    if count > 128 {
      let edges: Vec<_> = mg.get_incoming_connections(&id).collect();
      if let Some(origins) = origins {
        origins.extend(edges.iter().filter_map(|e| e.original_module_identifier));
      }
      let mut batches: Vec<_> = edges.chunks(128).map(|chunk| (chunk, Vec::new())).collect();
      for_each_batch(&mut batches, 1, |_, items| {
        for (chunk, output) in items {
          *output = collect(chunk);
        }
      });
      info
        .incoming
        .reserve(batches.iter().map(|(_, rows)| rows.len()).sum());
      for (_, rows) in batches {
        info.incoming.extend(rows);
      }
    } else {
      for edge in mg.get_incoming_connections(&id) {
        if let Some(origins) = &mut origins
          && let Some(origin) = edge.original_module_identifier
        {
          origins.push(origin);
        }
        if !redundant(info.incoming.last(), edge)
          && let Some(fact) = capture(edge)
        {
          info.incoming.push(fact);
        }
      }
    }
    info
  }
}

impl IncomingReference {
  fn applies_to(&self, runtime: &RuntimeSpec) -> bool {
    self
      .active_runtimes
      .as_ref()
      .is_none_or(|spec| !spec.is_disjoint(runtime))
  }
}

impl OptimizationBailoutReason for DeferredRootBailout {
  fn message(
    &self,
    module: ModuleIdentifier,
    graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> String {
    let prefix = format!("ModuleConcatenation bailout: Cannot concat with {module}");
    let info = &self.snapshot.facts[&module];
    if let Some(reason) = inner_module_bailout(graph, module) {
      return format!("{prefix}: {}", reason.detail(module, compilation));
    }
    let root = &self.snapshot.facts[&self.root];
    let readable = |id| {
      get_cached_readable_identifier(
        &id,
        graph,
        &compilation.module_static_cache,
        &compilation.options.context,
      )
    };
    let name = readable(module);
    let chunk_name = |key: &ChunkUkey| {
      self.snapshot.chunk_names[key]
        .as_deref()
        .unwrap_or("unnamed chunk(s)")
    };
    let missing = root
      .chunks
      .iter()
      .filter(|k| !info.chunks.contains(k))
      .map(chunk_name)
      .sorted_unstable()
      .collect::<Vec<_>>();
    if !missing.is_empty() {
      let chunks = info
        .chunks
        .iter()
        .map(chunk_name)
        .sorted_unstable()
        .join(", ");
      return format!(
        "{prefix}: Module {name} is not in the same chunk(s) (expected in chunk(s) {}, module is in chunk(s) {chunks})",
        missing.join(", ")
      );
    }

    // A guarded use cannot make a full import from the same origin
    // runtime-dependent. Keep unsupported syntax for the explanation below.
    let mut covered = IdentifierSet::default();
    if self.runtime.len() > 1 {
      for edge in &info.incoming {
        if let Some(origin) = edge.origin
          && edge
            .active_runtimes
            .as_ref()
            .is_none_or(|set| self.runtime.is_subset(set))
        {
          covered.insert(origin);
        }
      }
    }
    let mut others = IdentifierSet::default();
    for edge in info.incoming.iter().filter(|e| e.applies_to(&self.runtime)) {
      let Some(origin) = edge.origin else {
        return format!("{prefix}: Module {name} is referenced");
      };
      if let Some(set) = &edge.active_runtimes
        && !self.runtime.is_subset(set)
        && !covered.contains(&origin)
      {
        return format!(
          "{prefix}: Module {name} is runtime-dependent referenced by these modules: {} (expected runtime {}, module is only referenced in {set})",
          readable(origin),
          self.runtime
        );
      }
      if origin != self.root && origin != module {
        others.insert(origin);
      }
    }
    let different = others
      .iter()
      .filter(|id| {
        !root
          .chunks
          .iter()
          .all(|k| self.snapshot.facts[*id].chunks.contains(k))
      })
      .map(|&id| readable(id))
      .sorted()
      .collect::<Vec<_>>();
    if !different.is_empty() {
      return format!(
        "{prefix}: Module {name} is referenced from different chunks by these modules: {}",
        different.join(", ")
      );
    }
    self
      .blocking_importer_reason(module, others, &prefix, readable, compilation)
      .unwrap_or(prefix)
  }
}

impl DeferredRootBailout {
  fn blocking_importer_reason(
    &self,
    module: ModuleIdentifier,
    others: IdentifierSet,
    prefix: &str,
    readable: impl Fn(ModuleIdentifier) -> Arc<str>,
    compilation: &Compilation,
  ) -> Option<String> {
    // Direct importers can themselves be ungrouped targets. Follow their
    // captured incoming edges as well, visiting a cycle only once.
    let mut pending = IdentifierIndexSet::default();
    pending.insert(module);
    pending.extend(others.into_iter().sorted_unstable());
    let mut next = 0;
    while let Some(&id) = pending.get_index(next) {
      next += 1;
      let fact = &self.snapshot.facts[&id];
      let (id, fact) = match fact.group_root {
        Some(root) => (root, &self.snapshot.facts[&root]),
        None => (id, fact),
      };
      if let Some(reason) = inner_module_bailout(compilation.get_module_graph(), id) {
        return Some(format!(
          "{prefix} because of {id}: {}",
          reason.detail(id, compilation)
        ));
      }
      let mut syntax: IdentifierMap<Vec<&'static str>> = IdentifierMap::default();
      for edge in &fact.incoming {
        let Some(origin) = edge.origin else { continue };
        if origin == id || !edge.applies_to(&self.runtime) {
          continue;
        }
        if let Some(kind) = edge.unsupported {
          syntax.entry(origin).or_default().push(kind);
        } else if id != module && origin != self.root && self.snapshot.facts.contains_key(&origin) {
          pending.insert(origin);
        }
      }
      if !syntax.is_empty() {
        let list = syntax
          .keys()
          .copied()
          .sorted_unstable()
          .map(|id| {
            let deps = syntax.get_mut(&id).expect("importer");
            deps.sort_introsort();
            format!("{} (referenced with {})", readable(id), deps.join(","))
          })
          .join(", ");
        return Some(format!(
          "{prefix}: Module {} is referenced from these modules with unsupported syntax: {list}",
          readable(id)
        ));
      }
    }
    None
  }
}
