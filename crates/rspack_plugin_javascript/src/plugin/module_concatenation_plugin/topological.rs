//! Single-root scope hoisting with no speculative importer search.
//! A dependency can join a factory only after every active importer has
//! been assigned to that factory. Cycles are decided as a single unit.
use super::*;

type Edges = SmallVec<[usize; 2]>;

pub(super) struct Node {
  pub(super) id: ModuleIdentifier,
  pub(super) can_be_root: bool,
  pub(super) can_be_inner: bool,
}

struct ImportGraph<'a> {
  compilation: &'a Compilation,
  indices: IdentifierMap<usize>,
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
  nodes: &[Node],
  ignorable_dynamic_star_export_dependencies: &HashSet<DependencyId>,
) -> Vec<ConcatConfiguration> {
  let mg = compilation.get_module_graph();
  let artifact = &compilation.build_chunk_graph_artifact;
  let cg = &artifact.chunk_graph;
  let indices: IdentifierMap<_> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();

  let graph = ImportGraph {
    compilation,
    indices,
    ignorable_dynamic_star_export_dependencies,
  };
  let parents: Vec<Edges> = nodes
    .par_iter()
    .map_init(IdentifierSet::default, |seen, node| {
      if !node.can_be_inner {
        return Edges::new();
      }
      let id = node.id;
      let runtime =
        RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
      graph.importers(id, &runtime, None, mg.get_incoming_connections(&id), seen)
    })
    .collect();
  let owners = assign_groups(&parents);
  let mut groups: FxHashMap<usize, ConcatConfiguration> = FxHashMap::default();
  let new_group = |root: usize| {
    let id = nodes[root].id;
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
    if root != i && nodes[root].can_be_root {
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
      || owners[i] != i
      || groups.contains_key(&i)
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
      let root = owners[first];
      if nodes[root].can_be_root && parents.iter().all(|&p| owners[p] == root) {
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
  groups.sort_unstable_by_key(|g| g.root_module);
  groups
}

// Kosaraju's two passes use explicit stacks to handle deep import chains.
fn components(deps: &[Edges], parents: &[Edges]) -> (Vec<usize>, Vec<Edges>) {
  let mut visited = vec![false; deps.len()];
  let mut finished = Vec::with_capacity(deps.len());
  let mut stack = Vec::new();
  for start in 0..deps.len() {
    if visited[start] {
      continue;
    }
    stack.push((start, false));
    while let Some((id, exit)) = stack.pop() {
      if exit {
        finished.push(id);
      } else if !visited[id] {
        visited[id] = true;
        stack.push((id, true));
        stack.extend(deps[id].iter().map(|&d| (d, false)));
      }
    }
  }
  let mut component = vec![usize::MAX; deps.len()];
  let mut members = vec![];
  let mut todo = Vec::new();
  for start in finished.into_iter().rev() {
    if component[start] != usize::MAX {
      continue;
    }
    let mut part = Edges::new();
    todo.push(start);
    while let Some(id) = todo.pop() {
      if component[id] != usize::MAX {
        continue;
      }
      component[id] = members.len();
      part.push(id);
      todo.extend(parents[id].iter().copied());
    }
    members.push(part);
  }
  (component, members)
}

fn assign_groups(parents: &[Edges]) -> Vec<usize> {
  let mut deps = vec![Edges::new(); parents.len()];
  for (id, importers) in parents.iter().enumerate() {
    for &p in importers {
      deps[p].push(id);
    }
  }
  let (component, members) = components(&deps, parents);
  let mut remaining = vec![0usize; members.len()];
  for (id, importers) in parents.iter().enumerate() {
    remaining[component[id]] += importers
      .iter()
      .filter(|&&p| component[p] != component[id])
      .count();
  }
  let mut ready: VecDeque<_> = remaining.iter().positions(|&n| n == 0).collect();
  let mut owner: Vec<_> = (0..parents.len()).collect();
  // Count cross-component edges, not just predecessor SCCs: if an SCC
  // stays split, its individual members may have different owners.
  while let Some(c) = ready.pop_front() {
    let mut incoming = members[c]
      .iter()
      .flat_map(|&id| parents[id].iter())
      .filter(|&&p| component[p] != c)
      .map(|&p| owner[p]);
    if let Some(root) = incoming.next()
      && incoming.all(|other| other == root)
    {
      for &id in &members[c] {
        owner[id] = root;
      }
    }
    for &id in &members[c] {
      for &to in &deps[id] {
        let next = component[to];
        if next == c {
          continue;
        }
        remaining[next] -= 1;
        if remaining[next] == 0 {
          ready.push_back(next);
        }
      }
    }
  }
  owner
}
