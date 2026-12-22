//! Single-root scope hoisting with no speculative importer search.
//! A dependency can join a factory only after every active importer has
//! been assigned to that factory. Cycles are decided as a single unit.
use super::*;

type Edges = SmallVec<[u32; 2]>;

pub(super) struct Node {
  pub(super) id: ModuleIdentifier,
  pub(super) can_be_root: bool,
  pub(super) can_be_inner: bool,
  pub(super) grouped: bool,
}

struct ImportGraph<'a> {
  compilation: &'a Compilation,
  indices: IdentifierMap<u32>,
  ignorable_dynamic_star_export_dependencies: &'a HashSet<DependencyId>,
}

impl ImportGraph<'_> {
  // A blocked module may still absorb its dependencies, but cannot become
  // an inner module itself. Never cross a factory boundary within a runtime.
  fn importers<'a>(
    &self,
    id: ModuleIdentifier,
    runtime: &RuntimeSpec,
    local_chunk: Option<ChunkUkey>,
    incoming: impl Iterator<Item = &'a ModuleGraphConnection>,
    seen: &mut IdentifierSet,
  ) -> Edges {
    let compilation = self.compilation;
    let mg = compilation.get_module_graph();
    let cg = &compilation.build_chunk_graph_artifact.chunk_graph;
    if runtime.is_empty() {
      return Edges::new();
    }
    // Equal chunk sets below imply equal runtime sets. For shared chunks,
    // a condition true for the union may still be false for one entry.
    let mut individual_runtimes = None;
    let mut parents = Edges::new();
    let mut pending = SmallVec::<[ModuleIdentifier; 2]>::new();
    seen.clear();
    for edge in incoming {
      let state = |spec: &RuntimeSpec| {
        edge.active_state(
          mg,
          Some(spec),
          &compilation.module_graph_cache_artifact,
          &compilation
            .build_module_graph_artifact
            .side_effects_state_artifact,
          &compilation.exports_info_artifact,
        )
      };
      let active = state(runtime);
      if edge.conditional && runtime.len() > 1 {
        let specs = individual_runtimes.get_or_insert_with(|| {
          runtime
            .iter()
            .map(|&r| RuntimeSpec::from_iter([r]))
            .collect::<Vec<_>>()
        });
        if specs.iter().any(|spec| state(spec) != active) {
          return Edges::new();
        }
      }
      if active.is_false() {
        continue;
      }
      let Some(origin) = edge.original_module_identifier else {
        return Edges::new();
      };
      if cg.get_number_of_module_chunks(origin) == 0 {
        continue;
      }
      let dep = mg.dependency_by_id(&edge.dependency_id);
      if !active.is_true()
        || !is_esm_dep_like(dep)
        || dep.get_phase().is_defer()
        || edge.resolved_original_module_identifier != Some(origin)
      {
        return Edges::new();
      }
      // A non-ESM self-reference (for example CSS composition) may still
      // require the module's own factory at runtime.
      if origin == id || seen.contains(&origin) {
        continue;
      }
      let Some(&i) = self.indices.get(&origin) else {
        return Edges::new();
      };
      let other = cg.get_module_chunks(origin);
      let colocated = match local_chunk {
        Some(key) => other.len() == 1 && other.contains(&key),
        None => {
          let chunks = cg.get_module_chunks(id);
          other.len() == chunks.len() && other.is_subset(chunks)
        }
      };
      if !colocated {
        return Edges::new();
      }
      // An unknown export surface can still forward statically named bindings.
      let known = matches!(
        compilation
          .exports_info_artifact
          .get_exports_info_data(&origin)
          .other_exports_info()
          .provided(),
        Some(ExportProvided::NotProvided)
      );
      if !known
        && !self
          .ignorable_dynamic_star_export_dependencies
          .contains(dep.id())
        && dep
          .as_module_dependency()
          .expect("module dependency")
          .get_referenced_exports(
            mg,
            &compilation.module_graph_cache_artifact,
            &compilation.exports_info_artifact,
            None,
          )
          .iter()
          .any(|item| item.name.is_empty())
      {
        // A separate import from the same module may name the binding.
        pending.push(origin);
        continue;
      }
      seen.insert(origin);
      parents.push(i);
    }
    if pending.iter().any(|id| !seen.contains(id)) {
      return Edges::new();
    }
    parents
  }
}

pub(super) fn plan(
  compilation: &Compilation,
  nodes: &mut [Node],
  ignorable_dynamic_star_export_dependencies: &HashSet<DependencyId>,
) -> Vec<ConcatConfiguration> {
  let mg = compilation.get_module_graph();
  let artifact = &compilation.build_chunk_graph_artifact;
  let cg = &artifact.chunk_graph;
  // Reserve u32::MAX for modules that have not yet been assigned.
  let count = u32::try_from(nodes.len()).expect("too many modules for concatenation");
  let indices = nodes.iter().zip(0..count).map(|(n, i)| (n.id, i)).collect();

  let graph = ImportGraph {
    compilation,
    indices,
    ignorable_dynamic_star_export_dependencies,
  };
  let parents: Vec<Edges> = nodes
    .par_iter()
    .with_min_len(64)
    .map_init(IdentifierSet::default, |seen, node| {
      if !node.can_be_inner {
        return Edges::new();
      }
      let id = node.id;
      // A single chunk already owns exactly the runtime set we need.
      let chunks = cg.get_module_chunks(id);
      let merged;
      let runtime = if chunks.len() == 1 {
        artifact
          .chunk_by_ukey
          .expect_get(chunks.iter().next().expect("one chunk"))
          .runtime()
      } else {
        merged =
          RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
        &merged
      };
      graph.importers(id, runtime, None, mg.get_incoming_connections(&id), seen)
    })
    .collect();
  let owners = assign_groups(&parents);
  drop(parents);
  let mut groups: FxHashMap<u32, ConcatConfiguration> = FxHashMap::default();
  let new_group = |root: u32| {
    let id = nodes[root as usize].id;
    let runtime =
      RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
    let exports = compilation.exports_info_artifact.get_exports_info_data(&id);
    let active_runtime = match filter_runtime(Some(&runtime), |r| exports.is_module_used(r)) {
      RuntimeCondition::Boolean(true) => Some(runtime),
      RuntimeCondition::Boolean(false) => None,
      RuntimeCondition::Spec(spec) => Some(spec),
    };
    ConcatConfiguration::new(id, active_runtime)
  };
  for (i, &root) in owners.iter().enumerate() {
    if root as usize != i && nodes[root as usize].can_be_root {
      groups
        .entry(root)
        .or_insert_with(|| new_group(root))
        .add(nodes[i].id);
    }
  }

  // Entry chunks can already contain separate copies of a module. Partition
  // incoming edges by runtime so a require in one entry does not block ESM
  // concatenation in another. Never create a new copy or split a shared root.
  let mut seen = IdentifierSet::default();
  for (i, node) in nodes.iter().enumerate() {
    let id = node.id;
    if !node.can_be_inner
      || owners[i] as usize != i
      || groups.contains_key(&(i as u32))
      || cg.get_number_of_module_chunks(id) < 2
    {
      continue;
    }
    let chunks = cg.get_module_chunks(id);
    let mut by_runtime = FxHashMap::default();
    if !chunks.iter().all(|key| {
      let runtime = artifact.chunk_by_ukey.expect_get(key).runtime();
      !runtime.is_empty()
        && runtime
          .iter()
          .all(|&r| by_runtime.insert(r, *key).is_none())
    }) {
      continue;
    }
    let mut local: FxHashMap<_, Vec<_>> = FxHashMap::default();
    for edge in mg.get_incoming_connections(&id) {
      let Some(origin) = edge.original_module_identifier else {
        local.clear();
        break;
      };
      if cg.get_number_of_module_chunks(origin) == 0 {
        continue;
      }
      for r in cg
        .get_module_runtimes_iter(origin, &artifact.chunk_by_ukey)
        .flat_map(|rt| rt.iter())
      {
        if let Some(&key) = by_runtime.get(r) {
          local.entry(key).or_default().push(edge);
        }
      }
    }
    for (key, edges) in local {
      let runtime = artifact.chunk_by_ukey.expect_get(&key).runtime();
      let parents = graph.importers(id, runtime, Some(key), edges.into_iter(), &mut seen);
      let Some(&first) = parents.first() else {
        continue;
      };
      let root = owners[first as usize];
      if nodes[root as usize].can_be_root && parents.iter().all(|&p| owners[p as usize] == root) {
        groups
          .entry(root)
          .or_insert_with(|| new_group(root))
          .add(id);
      }
    }
  }
  let mut groups = groups.into_values().collect::<Vec<_>>();
  // Empty star targets may omit the wrapper only if they actually join the group.
  if !ignorable_dynamic_star_export_dependencies.is_empty() {
    groups.retain(|group| {
      group.modules.iter().all(|id| {
        mg.module_by_identifier(id)
          .expect("module")
          .build_info()
          .all_star_exports
          .iter()
          .all(|dep| {
            !ignorable_dynamic_star_export_dependencies.contains(dep)
              || mg
                .module_identifier_by_dependency_id(dep)
                .is_some_and(|target| group.modules.contains(target))
          })
      })
    });
  }
  // Reuse the existing dense index for diagnostics and name prewarming.
  // A module may occur in several groups in independent runtimes.
  for group in &groups {
    for id in &group.modules {
      nodes[graph.indices[id] as usize].grouped = true;
    }
  }
  groups.sort_unstable_by_key(|g| g.root_module);
  groups
}

// Follow edges towards importers. Tarjan finishes these components before
// the modules they import, so we can assign owners as soon as an SCC closes.
// No reverse adjacency lists, component graph or separate ready queue.
fn assign_groups(parents: &[Edges]) -> Vec<u32> {
  const UNASSIGNED: u32 = u32::MAX;
  let mut owners = vec![UNASSIGNED; parents.len()];
  let mut discovery = vec![0u32; parents.len()];
  let mut low = vec![0u32; parents.len()];
  let mut active = Vec::<u32>::new();
  // Explicit DFS frames (module, next edge) keep deep chains off the call stack.
  let mut frames = Vec::<(u32, u32)>::new();
  let mut time = 0;
  for start in 0..parents.len() {
    if owners[start] != UNASSIGNED {
      continue;
    }
    frames.push((start as u32, 0));
    while let Some((id, next)) = frames.last_mut() {
      let v = *id as usize;
      if *next == 0 {
        time += 1;
        discovery[v] = time;
        low[v] = time;
        active.push(*id);
      }
      if let Some(&p) = parents[v].get(*next as usize) {
        *next += 1;
        let importer = p as usize;
        if discovery[importer] == 0 {
          frames.push((p, 0));
        } else if owners[importer] == UNASSIGNED {
          low[v] = low[v].min(discovery[importer]);
        }
        continue;
      }
      let id = *id;
      frames.pop();
      if let Some(&(caller, _)) = frames.last() {
        low[caller as usize] = low[caller as usize].min(low[v]);
      }
      if low[v] != discovery[v] {
        continue;
      }

      let first = active
        .iter()
        .rposition(|&m| m == id)
        .expect("active SCC root");
      let members = &active[first..];
      // Only internal edges still have no owner here. Without a unique
      // external owner the members retain their individual factories.
      let mut external = members
        .iter()
        .flat_map(|&m| &parents[m as usize])
        .map(|&p| owners[p as usize])
        .filter(|&o| o != UNASSIGNED);
      let owner = external.next().filter(|&root| external.all(|o| o == root));
      for &m in members {
        owners[m as usize] = owner.unwrap_or(m);
      }
      active.truncate(first);
    }
  }
  owners
}
