//! Render diagnostics only when stats asks for them. The snapshot contains
//! the original incoming edges, before groups replaced their root modules.
use std::sync::Arc;

use itertools::Itertools;
use rspack_collections::{IdentifierIndexSet, IdentifierMap, IdentifierSet};
use rspack_core::{
  ChunkUkey, Compilation, ModuleGraph, ModuleIdentifier, OptimizationBailoutReason,
  get_cached_readable_identifier,
};
use rspack_util::sort::SortExt;

use super::{DeferredRootBailout, inner_module_bailout};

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
