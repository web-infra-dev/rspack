//! Entry reachability and common evaluation sequences, following Turbopack's
//! turbopack-core/src/module_graph/merged_modules.rs. Rspack runs after chunk
//! splitting, so a factory must also have a single, unchanged chunk membership.
use fixedbitset::FixedBitSet;
use rspack_core::{ChunkGraph, CompilationModuleIds, ModuleId, ModuleIdsArtifact};
use rspack_error::Diagnostic;

use super::*;

#[plugin]
#[derive(Debug, Default)]
pub struct GraphModuleConcatenationPlugin {}

impl Plugin for GraphModuleConcatenationPlugin {
  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_chunk_modules
      .tap(optimize_graph::new(self));
    ctx
      .compilation_hooks
      .module_ids
      .tap(assign_aliases::new(self));
    Ok(())
  }
}

#[plugin_hook(CompilationOptimizeChunkModules for GraphModuleConcatenationPlugin)]
async fn optimize_graph(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  disable_incremental_passes(compilation);
  let candidates = ModuleConcatenationPlugin::default().candidates(compilation);
  let groups = plan(compilation, candidates);
  apply_configurations(compilation, groups, vec![]).await?;
  Ok(None)
}

// Public IDs must remain distinct for imports, namespace identity and the module
// cache. Allocate after the normal ID plugins, including in named-ID builds.
#[plugin_hook(CompilationModuleIds for GraphModuleConcatenationPlugin, stage = 9000)]
async fn assign_aliases(
  &self,
  compilation: &Compilation,
  module_ids: &mut ModuleIdsArtifact,
  _preserved: &ModuleIdsArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<()> {
  let mg = compilation.get_module_graph();
  let mut used: HashSet<_> = module_ids.values().cloned().collect();
  let mut aliases = vec![];
  for (id, primary) in module_ids.iter() {
    if let Some(group) = mg
      .module_by_identifier(id)
      .and_then(|m| m.downcast_ref::<ConcatenatedModule>())
    {
      let mut index = 0;
      for entry in &group.graph_entries {
        loop {
          let alias = ModuleId::from(format!("{}~{index}", primary.as_str()));
          index += 1;
          if used.insert(alias.clone()) {
            aliases.push((entry.module, alias));
            break;
          }
        }
      }
    }
  }
  for (id, alias) in aliases {
    ChunkGraph::set_module_id(module_ids, id, alias);
  }
  Ok(())
}

#[derive(Default)]
struct Node {
  imports: Vec<usize>,
  parents: Vec<usize>,
  entry: bool,
}

// Iterative DFS, including a marker for dependencies outside the merge graph.
const BARRIER: usize = usize::MAX;
fn postorder(nodes: &[Node], start: usize, seen: &mut [usize], epoch: usize, out: &mut Vec<usize>) {
  let mut stack = vec![(start, false)];
  while let Some((id, exit)) = stack.pop() {
    if exit || id == BARRIER {
      out.push(id);
    } else if seen[id] != epoch {
      seen[id] = epoch;
      stack.push((id, true));
      stack.extend(nodes[id].imports.iter().rev().map(|&m| (m, false)));
    }
  }
}

fn entry_sets(nodes: &[Node], entries: &[usize]) -> Vec<usize> {
  let mut seen = vec![0; nodes.len()];
  let mut order = vec![];
  let mut bits = vec![FixedBitSet::with_capacity(entries.len()); nodes.len()];
  for (i, &entry) in entries.iter().enumerate() {
    bits[entry].insert(i);
    postorder(nodes, entry, &mut seen, 1, &mut order);
  }
  // Reverse postorder propagates every acyclic edge in one pass. Back edges
  // enqueue a node again only when its set grew.
  let mut work: VecDeque<_> = order
    .into_iter()
    .rev()
    .filter(|&id| id != BARRIER)
    .collect();
  while let Some(id) = work.pop_front() {
    seen[id] = 0;
    for &to in &nodes[id].imports {
      if to == BARRIER || bits[id].is_subset(&bits[to]) {
        continue;
      }
      let [source, target] = bits.get_disjoint_mut([id, to]).expect("distinct nodes");
      target.union_with(source);
      if seen[to] == 0 {
        seen[to] = 1;
        work.push_back(to);
      }
    }
  }
  let mut intern = FxHashMap::default();
  bits
    .into_iter()
    .map(|set| {
      let next = intern.len();
      *intern.entry(set).or_insert(next)
    })
    .collect()
}

// Walking just the independent roots must reproduce the projected sequence.
// For example, an outside importer can use A directly *and* via B. Starting
// evaluation at A would skip B's earlier imports. Also reject unreachable
// cycles and cases where the independent roots would visit members out of order.
fn matches_evaluation_order(
  nodes: &[Node],
  part: &[usize],
  membership: &[usize],
  visited: &mut [bool],
) -> bool {
  let mut stack = vec![];
  let mut expected = part.iter();
  for &start in part {
    if !is_evaluation_root(nodes, start, membership) {
      continue;
    }
    stack.push((start, false));
    while let Some((id, exit)) = stack.pop() {
      if exit {
        if expected.next() != Some(&id) {
          return false;
        }
      } else if !visited[id] {
        visited[id] = true;
        stack.push((id, true));
        for &child in nodes[id].imports.iter().rev() {
          if child != BARRIER && membership[child] == membership[start] {
            stack.push((child, false));
          }
        }
      }
    }
  }
  expected.next().is_none()
}

fn is_evaluation_root(nodes: &[Node], id: usize, membership: &[usize]) -> bool {
  nodes[id]
    .parents
    .iter()
    .all(|&p| membership[p] != membership[id])
}

fn plan(compilation: &Compilation, candidates: Candidates) -> Vec<ConcatConfiguration> {
  let Candidates {
    mut roots,
    ignorable_dynamic_star_export_dependencies,
    inners,
    cache,
  } = candidates;
  let mg = compilation.get_module_graph();
  // A runtime-dependent edge cannot be represented by an unconditional
  // evaluation sequence. Keep such runtimes behind their own factories.
  roots.retain(|id| {
    // A shared execution trace can include non-JS siblings (for example
    // extracted CSS). Only JS modules can provide a body for this factory.
    let module = mg.module_by_identifier(id).expect("candidate module");
    cache[id].runtime.len() == 1
      && module.module_type().is_js_like()
      && module.downcast_ref::<NormalModule>().is_some()
      && module.source_types(mg) == [SourceType::JavaScript]
      && !module
        .build_info()
        .all_star_exports
        .iter()
        .any(|dep| ignorable_dynamic_star_export_dependencies.contains(dep))
  });
  roots.sort_unstable();
  let indices: IdentifierMap<_> = roots.iter().enumerate().map(|(i, &id)| (id, i)).collect();
  let mut nodes: Vec<_> = roots
    .iter()
    .map(|id| {
      let incoming = &cache[id].incomings;
      let entry = !inners.contains(id)
        || !incoming.from_non_modules.is_empty()
        || incoming.from_modules.iter().any(|(origin, edges)| {
          edges.iter().any(|e| {
            e.active
              && (!e.is_esm
                || !indices.contains_key(origin)
                || mg.dependency_by_id(&e.dependency_id).get_phase().is_defer()
                || cache[origin].runtime != cache[id].runtime)
          })
        });
      Node {
        entry,
        ..Default::default()
      }
    })
    .collect();
  for (i, id) in roots.iter().enumerate() {
    let mut ordered = vec![];
    for edge in &cache[id].connections {
      if !edge.active {
        continue;
      }
      let con = mg
        .connection_by_id(&edge.connection_id)
        .expect("cached edge");
      let dep = mg.dependency_by_id(&con.dependency_id);
      let target = indices.get(&edge.module_identifier).copied();
      let mut to = BARRIER;
      if let Some(target) = target {
        if edge.can_concatenate
          && !dep.get_phase().is_defer()
          && cache[id].runtime == cache[&edge.module_identifier].runtime
        {
          to = target;
          nodes[target].parents.push(i);
        } else {
          nodes[target].entry = true;
        }
      }
      ordered.push((dep.source_order(), dep.range().map(|r| r.start), to));
    }
    ordered.sort_by_key(|&(order, start, _)| (order, start));
    nodes[i].imports = ordered.into_iter().map(|(_, _, to)| to).collect();
    nodes[i].imports.dedup();
  }
  let entries: Vec<_> = (0..roots.len())
    .filter(|&i| nodes[i].entry || nodes[i].parents.is_empty())
    .collect();
  let sets = entry_sets(&nodes, &entries);

  // Intersect adjacent pairs of the projected postorders. This yields the
  // maximal common runs without comparing every pair of entry sequences.
  let mut next = vec![None; roots.len()];
  let mut seen = vec![0; roots.len()];
  let mut order = vec![];
  let mut contiguous = vec![true; roots.len()];
  let mut last = vec![None; roots.len()];
  for (epoch, &entry) in entries.iter().enumerate() {
    order.clear();
    postorder(&nodes, entry, &mut seen, epoch + 1, &mut order);
    for (pos, &id) in order.iter().enumerate().rev() {
      if id == BARRIER {
        continue;
      }
      let slot = &mut last[sets[id]];
      let successor = slot
        .replace((epoch, id))
        .filter(|&(e, _)| e == epoch)
        .map_or(BARRIER, |(_, id)| id);
      if successor != BARRIER && order.get(pos + 1) != Some(&successor) {
        contiguous[id] = false;
      }
      next[id] = Some(match next[id] {
        Some(old) if old != successor => BARRIER,
        _ => successor,
      });
    }
  }
  let mut has_prev = vec![false; roots.len()];
  for (i, edge) in next.iter_mut().enumerate() {
    if let Some(to) = *edge
      && to != BARRIER
    {
      let a = roots[i];
      let b = roots[to];
      if cache[&a].number_of_chunks != cache[&b].number_of_chunks
        || !cache[&a]
          .chunks
          .iter()
          .all(|c| cache[&b].chunks.contains(c))
        || mg
          .module_by_identifier(&a)
          .expect("candidate module")
          .get_layer()
          != mg
            .module_by_identifier(&b)
            .expect("candidate module")
            .get_layer()
      {
        *edge = None;
      } else {
        has_prev[to] = true;
      }
    }
  }
  let mut result = vec![];
  let mut membership = vec![BARRIER; roots.len()];
  let mut visited = vec![false; roots.len()];
  for start in 0..roots.len() {
    if has_prev[start] {
      continue;
    }
    let mut run = vec![];
    let mut current = Some(start);
    while let Some(id) = current
      && id != BARRIER
    {
      membership[id] = start;
      run.push(id);
      current = next[id];
    }
    if run.len() < 2 {
      continue;
    }
    let external = |i: usize, membership: &[usize]| {
      nodes[i].entry
        || nodes[i].parents.is_empty()
        || nodes[i]
          .parents
          .iter()
          .any(|&p| membership[p] != membership[i])
    };
    // With a single entry the factory itself visits intervening imports.
    // For multiple entries, split at gaps instead of evaluating B before P
    // in A, P, B. Keep the common runs on either side of a gap.
    let multiple = run
      .iter()
      .filter(|&&id| external(id, &membership))
      .nth(1)
      .is_some();
    let parts = run.split_inclusive(|&id| multiple && !contiguous[id]);
    for part in parts.clone() {
      for &id in part {
        membership[id] = part[0];
      }
    }
    for part in parts {
      if part.len() < 2 {
        continue;
      }
      let (&root, rest) = part.split_last().expect("non-empty sequence");
      if rest.iter().any(|&i| nodes[i].entry)
        || !external(root, &membership)
        || !is_evaluation_root(&nodes, root, &membership)
        || !matches_evaluation_order(&nodes, part, &membership, &mut visited)
      {
        continue;
      }
      let mut config =
        ConcatConfiguration::new(roots[root], Some(cache[&roots[root]].runtime.clone()));
      for &id in rest {
        if external(id, &membership) {
          config.graph_entries.push(GraphEntry {
            module: roots[id],
            is_evaluation_root: is_evaluation_root(&nodes, id, &membership),
          });
        }
        config.add(roots[id]);
      }
      result.push(config);
    }
  }
  result
}
