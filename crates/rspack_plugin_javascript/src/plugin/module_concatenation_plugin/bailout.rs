//! Preserve the pre-concatenation graph facts needed by deferred stats messages.
use std::sync::Arc;

use itertools::Itertools;
use rayon::prelude::*;
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, DependenciesBlock, ModuleGraph, ModuleGraphConnection, ModuleIdentifier,
  OptimizationBailoutItem, OptimizationBailoutReason, RuntimeCondition, RuntimeSpec,
  concatenated_module::is_esm_dep_like, filter_runtime, get_cached_readable_identifier,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
  ConcatConfiguration, module_runtime,
  selection::{InnerBailout, InnerBailouts, Node},
};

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
  reason: Option<Arc<InnerBailout>>,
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
  facts: IdentifierMap<ModuleBailoutInfo>,
  chunk_names: FxHashMap<ChunkUkey, Option<Box<str>>>,
}

#[derive(Debug)]
struct RootBailout {
  root: ModuleIdentifier,
  runtime: RuntimeSpec,
  snapshot: Arc<BailoutSnapshot>,
}

pub(super) fn record_bailouts(
  compilation: &mut Compilation,
  nodes: &[Node],
  reasons: &InnerBailouts,
  groups: &[ConcatConfiguration],
) {
  let roots = collect_ungrouped_root_imports(compilation, nodes);
  if roots.is_empty() {
    return;
  }
  let snapshot = Arc::new(BailoutSnapshot::capture(
    compilation,
    &roots,
    reasons,
    groups,
  ));
  let mg = compilation.get_module_graph_mut();
  for UngroupedRootImports {
    root,
    runtime,
    targets,
  } in roots
  {
    let reason: Arc<dyn OptimizationBailoutReason> = Arc::new(RootBailout {
      root,
      runtime,
      snapshot: Arc::clone(&snapshot),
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
  nodes: &[Node],
) -> Vec<UngroupedRootImports> {
  let mg = compilation.get_module_graph();
  nodes
    .par_iter()
    .with_min_len(128)
    .filter_map(|node| {
      let root = node.id;
      if !node.can_be_root || node.grouped {
        return None;
      }
      let runtime = module_runtime(compilation, root);
      let mut targets = mg
        .module_by_identifier(&root)
        .expect("root")
        .get_dependencies()
        .iter()
        .filter_map(|dep| {
          if !is_esm_dep_like(dep.as_ref()) {
            return None;
          }
          let edge = mg.connection_by_dependency_id(dep.id())?;
          let target = *edge.module_identifier();
          (target != root && is_active(compilation, edge, Some(&runtime))).then_some(target)
        })
        .collect::<SmallVec<[_; 2]>>();
      targets.sort_unstable();
      targets.dedup();
      (!targets.is_empty()).then(|| UngroupedRootImports {
        root,
        runtime: runtime.into_owned(),
        targets,
      })
    })
    .collect()
}

impl BailoutSnapshot {
  fn capture(
    compilation: &Compilation,
    roots: &[UngroupedRootImports],
    reasons: &InnerBailouts,
    groups: &[ConcatConfiguration],
  ) -> Self {
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let targets: IdentifierSet = roots
      .iter()
      .flat_map(|root| root.targets.iter().copied())
      .collect();
    let mut needed = targets.clone();
    for &target in &targets {
      if !reasons.contains_key(&target) {
        needed.extend(
          mg.get_incoming_connections(&target)
            .filter_map(|e| e.original_module_identifier),
        );
      }
    }
    needed.extend(roots.iter().map(|root| root.root));
    let mut facts: IdentifierMap<_> = needed
      .into_par_iter()
      .map(|id| {
        (
          id,
          ModuleBailoutInfo::capture(compilation, id, targets.contains(&id), reasons),
        )
      })
      .collect();
    // An importer may already belong to a group whose root is several hops
    // away. Members cover every root chunk, so equal counts exclude modules
    // with copies outside this group.
    for group in groups {
      let Some(reason) = reasons.get(&group.root_module) else {
        continue;
      };
      let root_chunks = artifact.chunk_graph.get_module_chunks(group.root_module);
      for id in group.modules.iter().skip(1) {
        if let Some(info) = facts.get_mut(id)
          && info.chunks.len() == root_chunks.len()
          && !targets.contains(id)
        {
          info.reason = Some(Arc::clone(reason));
        }
      }
    }
    let mut chunk_names = FxHashMap::default();
    for info in facts.values() {
      for &key in &info.chunks {
        chunk_names.entry(key).or_insert_with(|| {
          artifact
            .chunk_by_ukey
            .expect_get(&key)
            .name()
            .map(Into::into)
        });
      }
    }

    Self { facts, chunk_names }
  }
}

impl ModuleBailoutInfo {
  fn capture(
    compilation: &Compilation,
    id: ModuleIdentifier,
    target: bool,
    reasons: &InnerBailouts,
  ) -> Self {
    let mg = compilation.get_module_graph();
    let artifact = &compilation.build_chunk_graph_artifact;
    let cg = &artifact.chunk_graph;
    let mut info = ModuleBailoutInfo {
      reason: reasons.get(&id).map(Arc::clone),
      ..Default::default()
    };
    if cg.get_number_of_module_chunks(id) == 0 {
      return info;
    }
    info.chunks.extend(cg.get_module_chunks(id).iter().copied());
    if info.reason.is_some() {
      return info;
    }
    let runtime = module_runtime(compilation, id);

    for edge in mg.get_incoming_connections(&id) {
      let dep = mg.dependency_by_id(&edge.dependency_id);
      let unsupported = (!is_esm_dep_like(dep)).then(|| dep.dependency_type().as_str());
      if !target
        && unsupported.is_none()
        && !edge
          .original_module_identifier
          .is_some_and(|id| reasons.contains_key(&id))
      {
        continue;
      }
      let origin = edge.original_module_identifier;
      let condition = filter_runtime(Some(&runtime), |rt| {
        is_active(compilation, edge, rt)
          && origin.is_none_or(|mid| {
            cg.get_number_of_module_chunks(mid) > 0
              && cg
                .get_module_runtimes_iter(mid, &artifact.chunk_by_ukey)
                .any(|r| rt.is_none_or(|rt| !rt.is_disjoint(r)))
          })
      });
      let active_runtimes = match condition {
        RuntimeCondition::Boolean(false) => continue,
        RuntimeCondition::Boolean(true) => None,
        RuntimeCondition::Spec(spec) => Some(Box::new(spec)),
      };
      info.incoming.push(IncomingReference {
        origin,
        unsupported,
        active_runtimes,
      });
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

impl OptimizationBailoutReason for RootBailout {
  fn message(
    &self,
    module: ModuleIdentifier,
    graph: &ModuleGraph,
    compilation: &Compilation,
  ) -> String {
    let prefix = format!("ModuleConcatenation bailout: Cannot concat with {module}");
    let info = &self.snapshot.facts[&module];
    if let Some(reason) = &info.reason {
      return format!("{prefix}: {}", reason.message);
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

    let mut others = IdentifierSet::default();
    for edge in info.incoming.iter().filter(|e| e.applies_to(&self.runtime)) {
      let Some(origin) = edge.origin else {
        return format!("{prefix}: Module {name} is referenced");
      };
      if let Some(set) = &edge.active_runtimes
        && !self.runtime.is_subset(set)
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
      .importer_reason(module, others, &prefix, readable)
      .unwrap_or(prefix)
  }
}

impl RootBailout {
  fn importer_reason(
    &self,
    module: ModuleIdentifier,
    others: IdentifierSet,
    prefix: &str,
    readable: impl Fn(ModuleIdentifier) -> String,
  ) -> Option<String> {
    for id in std::iter::once(module).chain(others.into_iter().sorted_unstable()) {
      let fact = &self.snapshot.facts[&id];
      if let Some(reason) = &fact.reason {
        return Some(format!(
          "{prefix} because of {}: {}",
          reason.module, reason.message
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
        } else if id != module
          && origin != self.root
          && let Some(reason) = self
            .snapshot
            .facts
            .get(&origin)
            .and_then(|f| f.reason.as_ref())
        {
          return Some(format!(
            "{prefix} because of {}: {}",
            reason.module, reason.message
          ));
        }
      }
      if !syntax.is_empty() {
        let list = syntax
          .into_iter()
          .sorted_unstable_by_key(|(id, _)| *id)
          .map(|(id, deps)| {
            format!(
              "{} (referenced with {})",
              readable(id),
              deps.into_iter().sorted_unstable().join(",")
            )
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
