use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{
  CanInlineUse, Compilation, Dependency, DependencyId, DependencyType, EntryData,
  ExportsInfoArtifact, FactoryMeta, ModuleGraph, ModuleIdentifier, SideEffectsStateArtifact,
  build_module_graph::BuildModuleGraphArtifact, module_analyzed_side_effect_free,
  module_declared_side_effect_free,
};
use rspack_plugin_javascript::dependency::ESMImportSideEffectDependency;
use rustc_hash::FxHashSet;

use crate::dependency::MockModuleIdDependency;

fn is_executing(dep: &dyn Dependency) -> bool {
  use DependencyType as DT;
  if dep
    .downcast_ref::<MockModuleIdDependency>()
    .is_some_and(MockModuleIdDependency::is_unmock)
  {
    return false;
  }
  !matches!(
    dep.dependency_type(),
    DT::RequireResolve
      | DT::RequireResolveContext
      | DT::ImportMetaResolve
      | DT::ImportMetaResolveContext
      | DT::IsIncluded
      | DT::ModuleHotAccept
      | DT::ModuleHotDecline
      | DT::ImportMetaHotAccept
      | DT::ImportMetaHotDecline
  )
}

fn walk(
  seeds: impl IntoIterator<Item = ModuleIdentifier>,
  mut visit: impl FnMut(ModuleIdentifier, &mut dyn FnMut(ModuleIdentifier)),
) -> IdentifierSet {
  let mut visited = IdentifierSet::default();
  let mut stack: Vec<_> = seeds.into_iter().filter(|&id| visited.insert(id)).collect();
  while let Some(curr) = stack.pop() {
    visit(curr, &mut |id| {
      if visited.insert(id) {
        stack.push(id);
      }
    });
  }
  visited
}

fn mark_global(mg: &ModuleGraph, target: ModuleIdentifier) {
  if let Some(m) = mg.module_by_identifier(&target) {
    m.set_factory_meta(FactoryMeta {
      side_effect_free: Some(false),
    });
  }
}

fn disable_inline_exports(exports_info: &mut ExportsInfoArtifact, target: ModuleIdentifier) {
  let Some(root) = exports_info.get_exports_info_optional(&target) else {
    return;
  };
  // Prevent InlineExportsPlugin from inlining short constant or enum exports of a
  // mocked target without marking unused sibling exports as referenced.
  let mut stack = vec![root];
  while let Some(id) = stack.pop() {
    for info in exports_info
      .get_exports_info_mut_by_id(&id)
      .exports_mut()
      .values_mut()
    {
      info.set_can_inline_use(Some(CanInlineUse::No));
      if info.exports_info_owned()
        && let Some(nested) = info.exports_info()
      {
        stack.push(nested);
      }
    }
  }
}

fn collect_entry_roots<'a>(
  mg: &'a ModuleGraph,
  entry: &'a EntryData,
) -> impl Iterator<Item = ModuleIdentifier> + 'a {
  entry
    .all_dependencies()
    .filter_map(|id| mg.module_identifier_by_dependency_id(id).copied())
}

/// Returns `None` for global targets, `Some(empty)` for unreachable mocks, or `Some(P(M))`.
fn resolve_origins(
  mg: &ModuleGraph,
  global_roots: &IdentifierSet,
  root_to_entries: &IdentifierMap<Vec<usize>>,
  entries: &[Vec<ModuleIdentifier>],
  mockers: Vec<Option<ModuleIdentifier>>,
) -> Option<IdentifierSet> {
  let mocker_ids: Vec<_> = mockers.into_iter().collect::<Option<_>>()?;
  let up = walk(mocker_ids, |curr, push| {
    for conn in mg.get_incoming_connections(&curr) {
      if let Some(origin) = conn.original_module_identifier
        && is_executing(mg.dependency_by_id(&conn.dependency_id))
      {
        push(origin);
      }
    }
  });
  if up.iter().any(|id| global_roots.contains(id)) {
    return None;
  }

  let mut seeds: Vec<_> = up
    .iter()
    .filter_map(|id| root_to_entries.get(id))
    .flatten()
    .flat_map(|&i| entries[i].iter().copied())
    .collect();
  if seeds.is_empty() {
    return Some(IdentifierSet::default());
  }
  seeds.extend(global_roots.iter().copied());
  Some(walk(seeds, |curr, push| {
    for conn in mg.get_outgoing_connections(&curr) {
      if is_executing(mg.dependency_by_id(&conn.dependency_id)) {
        push(*conn.module_identifier());
      }
    }
  }))
}

fn collect_side_effect_deps(
  mg: &ModuleGraph,
  side_effects_state: &SideEffectsStateArtifact,
  analyze: bool,
  target: ModuleIdentifier,
  origins: &IdentifierSet,
  out: &mut Vec<DependencyId>,
) {
  walk([target], |curr, push| {
    for conn in mg.get_incoming_connections(&curr) {
      if let Some(origin) = conn.original_module_identifier
        && origins.contains(&origin)
        && mg
          .dependency_by_id(&conn.dependency_id)
          .is::<ESMImportSideEffectDependency>()
      {
        out.push(conn.dependency_id);
        if analyze
          && let Some(m) = mg.module_by_identifier(&origin)
          && module_declared_side_effect_free(m.as_ref()).is_none()
          && module_analyzed_side_effect_free(m.as_ref(), side_effects_state) == Some(true)
        {
          push(origin);
        }
      }
    }
  });
}

pub(crate) fn apply_mock_side_effects(
  compilation: &Compilation,
  artifact: &mut BuildModuleGraphArtifact,
  exports_info: &mut ExportsInfoArtifact,
  global_entries: Option<&FxHashSet<String>>,
) {
  let side_effects = compilation.options.optimization.side_effects;
  let inline_exports = compilation.options.optimization.inline_exports;
  if !side_effects.is_enable() && !inline_exports {
    return;
  }

  let mg = &artifact.module_graph;
  let mut mockers_by_target: IdentifierMap<Vec<Option<ModuleIdentifier>>> =
    IdentifierMap::default();
  let mut inline_targets = IdentifierSet::default();
  for (dep_id, dep) in mg.dependencies() {
    if let Some(mock_dep) = dep.downcast_ref::<MockModuleIdDependency>()
      && mock_dep.is_mock_target()
      && let Some(conn) = mg.connection_by_dependency_id(&dep_id)
      && let target = *conn.module_identifier()
      && let Some(m) = mg.module_by_identifier(&target)
    {
      if inline_exports {
        inline_targets.insert(target);
      }
      if side_effects.is_enable() && module_declared_side_effect_free(m.as_ref()) == Some(true) {
        mockers_by_target
          .entry(target)
          .or_default()
          .push(conn.original_module_identifier);
      }
    }
  }
  for target in inline_targets {
    disable_inline_exports(exports_info, target);
  }
  if mockers_by_target.is_empty() {
    return;
  }

  let Some(global_entries) = global_entries.filter(|_| {
    compilation.entries.len() > 1
      && !compilation
        .entries
        .values()
        .any(|e| e.options.depend_on.as_ref().is_some_and(|d| !d.is_empty()))
  }) else {
    mockers_by_target
      .into_keys()
      .for_each(|target| mark_global(mg, target));
    return;
  };

  let mut global_roots: IdentifierSet =
    collect_entry_roots(mg, &compilation.global_entry).collect();
  let mut root_to_entries: IdentifierMap<Vec<usize>> = IdentifierMap::default();
  let mut entries = Vec::new();
  for (name, entry_data) in &compilation.entries {
    let roots: Vec<_> = collect_entry_roots(mg, entry_data).collect();
    if global_entries.contains(name) {
      global_roots.extend(roots);
      continue;
    }
    let idx = entries.len();
    for &root in &roots {
      root_to_entries.entry(root).or_default().push(idx);
    }
    entries.push(roots);
  }

  let analyze = side_effects.is_true();
  let mut unconditional_se_deps = Vec::new();
  for (target, mockers) in mockers_by_target {
    let Some(origins) = resolve_origins(mg, &global_roots, &root_to_entries, &entries, mockers)
    else {
      mark_global(mg, target);
      continue;
    };
    if origins.is_empty() {
      continue;
    }
    collect_side_effect_deps(
      mg,
      &artifact.side_effects_state_artifact,
      analyze,
      target,
      &origins,
      &mut unconditional_se_deps,
    );
    artifact
      .side_effects_state_artifact
      .preserve_side_effects_for_origins(target, origins);
  }

  if !unconditional_se_deps.is_empty() {
    // Connections live in a checkpointed DenseIdOverlayMap, so clearing
    // `conditional` rolls back automatically on incremental rebuilds.
    let mg = artifact.get_module_graph_mut();
    for dep_id in unconditional_se_deps {
      if let Some(conn) = mg.connection_by_dependency_id_mut(&dep_id)
        && conn.conditional
      {
        conn.conditional = false;
      }
    }
  }
}
