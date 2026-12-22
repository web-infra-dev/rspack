//! Single-root scope hoisting with no speculative importer search.
//! A dependency can join a factory only after every active importer has
//! been assigned to that factory. Cycles are decided as a single unit.
use super::*;

type Edges = SmallVec<[usize; 2]>;

struct Node {
  id: ModuleIdentifier,
  can_import: bool,
}

pub(super) fn plan(
  compilation: &Compilation,
  eligible: EligibleModules,
) -> Vec<ConcatConfiguration> {
  let mg = compilation.get_module_graph();
  let artifact = &compilation.build_chunk_graph_artifact;
  let cg = &artifact.chunk_graph;
  let EligibleModules {
    roots,
    inners,
    ignorable_dynamic_star_export_dependencies,
    ..
  } = eligible;

  // Leave dynamic exports and runtime-specific activity to separate factories.
  // Asset and JSON modules may be leaves, but never roots of a JS group.
  let nodes: Vec<_> = roots
    .into_iter()
    .filter_map(|id| {
      let m = mg.module_by_identifier(&id)?;
      if !m.source_types(mg).contains(&SourceType::JavaScript)
        || m
          .build_info()
          .all_star_exports
          .iter()
          .any(|d| ignorable_dynamic_star_export_dependencies.contains(d))
      {
        return None;
      }
      let known = matches!(
        compilation
          .exports_info_artifact
          .get_exports_info_data(&id)
          .other_exports_info()
          .provided(),
        Some(ExportProvided::NotProvided)
      );
      Some(Node {
        id,
        can_import: known && m.module_type().is_js_like(),
      })
    })
    .collect();
  let indices: IdentifierMap<_> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();

  // An empty list is a hard boundary. A blocked module may still absorb
  // its own dependencies, but must not become an inner module itself.
  let importers: Vec<Edges> = nodes
    .par_iter()
    .map_init(IdentifierSet::default, |seen, node| {
      let id = node.id;
      if !inners.contains(&id) {
        return Edges::new();
      }
      let chunks = cg.get_module_chunks(id);
      let runtime =
        RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
      if runtime.is_empty() {
        return Edges::new();
      }
      // Equal chunk sets below imply equal runtime sets. For shared chunks,
      // a condition true for the union may still be false for one entry.
      let mut individual_runtimes = None;
      let mut parents = Edges::new();
      seen.clear();
      for edge in mg.get_incoming_connections(&id) {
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
        let active = state(&runtime);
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
        if origin == id || !seen.insert(origin) {
          continue;
        }
        let Some(&i) = indices.get(&origin) else {
          return Edges::new();
        };
        let other = cg.get_module_chunks(origin);
        if !nodes[i].can_import
          || chunks.len() != other.len()
          || !chunks.is_subset(other)
          || mg
            .module_by_identifier(&origin)
            .expect("importer")
            .get_layer()
            != mg.module_by_identifier(&id).expect("candidate").get_layer()
        {
          return Edges::new();
        }
        parents.push(i);
      }
      parents
    })
    .collect();
  let owners = assign_groups(&importers);
  let mut groups: FxHashMap<usize, ConcatConfiguration> = FxHashMap::default();
  for (i, root) in owners.into_iter().enumerate() {
    if root == i {
      continue;
    }
    groups
      .entry(root)
      .or_insert_with(|| {
        let id = nodes[root].id;
        let runtime =
          RuntimeSpec::from_runtimes(cg.get_module_runtimes_iter(id, &artifact.chunk_by_ukey));
        ConcatConfiguration::new(id, Some(runtime))
      })
      .add(nodes[i].id);
  }
  let mut groups = groups.into_values().collect::<Vec<_>>();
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
