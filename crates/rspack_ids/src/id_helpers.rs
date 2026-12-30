use std::{
  borrow::Cow,
  cmp::Ordering,
  hash::{Hash, Hasher},
  sync::Arc,
};

use futures::future::BoxFuture;
use itertools::{
  EitherOrBoth::{Both, Left, Right},
  Itertools,
};
use rspack_collections::Identifier;
use rspack_core::{
  Chunk, ChunkByUkey, ChunkGraph, ChunkGroupByUkey, ChunkGroupUkey, ChunkKind,
  ChunkNamedIdArtifact, ChunkUkey, Compilation, CompilerId, DependencyLocation,
  ExportsInfoArtifact, ExternalModule, Module, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleIdentifier, ModuleIdsArtifact, ModuleRef, SideEffectsStateArtifact,
  chunk_graph_chunk::ChunkId, compare_runtime,
};
use rspack_error::{Result, error};
use rspack_util::{
  comparators::{compare_ids, compare_numbers},
  concat_string,
  identifier::{make_paths_relative, push_make_paths_relative},
  number_hash::get_number_hash_combined,
};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

pub type ModuleFilterFn =
  Arc<dyn for<'a> Fn(CompilerId, &'a dyn Module) -> BoxFuture<'a, Result<bool>> + Send + Sync>;

pub(crate) fn should_assign_module_id_without_chunk(module: &dyn Module) -> bool {
  let build_meta = module.build_meta();
  build_meta.is_css_module() || build_meta.need_id_in_concatenation()
}

pub(crate) fn collect_used_module_ids_and_modules<T>(
  compilation: &Compilation,
  module_ids_artifact: &ModuleIdsArtifact,
) -> (FxHashSet<T>, Vec<ModuleIdentifier>)
where
  T: Eq + Hash + for<'a> From<&'a str>,
{
  collect_used_module_ids_and_candidates(compilation, module_ids_artifact, |id, _| id)
}

pub(crate) fn collect_used_module_ids_and_candidates<'a, T, C>(
  compilation: &'a Compilation,
  module_ids_artifact: &ModuleIdsArtifact,
  mut candidate: impl FnMut(ModuleIdentifier, &'a ModuleRef) -> C,
) -> (FxHashSet<T>, Vec<C>)
where
  T: Eq + Hash + for<'b> From<&'b str>,
{
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let mut modules = vec![];
  let mut used_ids = FxHashSet::default();

  // TODO: currently we don't have logic of compilation.usedModuleIds
  //   if (compilation.usedModuleIds) {
  //     for (const id of compilation.usedModuleIds) {
  //         usedIds.add(id + "");
  //     }
  //   }

  compilation
    .get_module_graph()
    .modules()
    .filter(|(_, module)| module.need_id())
    .for_each(|(&id, module)| {
      let module_id = ChunkGraph::get_module_id(module_ids_artifact, id);
      if let Some(module_id) = module_id {
        used_ids.insert(T::from(module_id.as_str()));
      } else if chunk_graph.get_number_of_module_chunks(id) != 0
        || should_assign_module_id_without_chunk(module.as_ref())
      {
        modules.push(candidate(id, module));
      }
    });
  (used_ids, modules)
}

pub async fn get_used_module_ids_and_modules_with_async_filter(
  compilation: &Compilation,
  module_ids_artifact: &ModuleIdsArtifact,
  filter: Option<&ModuleFilterFn>,
) -> Result<(FxHashSet<String>, Vec<ModuleIdentifier>)> {
  let chunk_graph = &compilation.build_chunk_graph_artifact.chunk_graph;
  let mut modules = vec![];
  let mut used_ids = FxHashSet::default();

  for module in compilation
    .get_module_graph()
    .modules()
    .map(|(_, module)| module)
    .filter(|m| m.need_id())
  {
    let module_id = ChunkGraph::get_module_id(module_ids_artifact, module.identifier());
    if let Some(module_id) = module_id {
      used_ids.insert(module_id.to_string());
    } else if (chunk_graph.get_number_of_module_chunks(module.identifier()) != 0
      || should_assign_module_id_without_chunk(module.as_ref()))
      && match filter {
        Some(filter) => filter(compilation.compiler_id(), module.as_ref()).await?,
        None => true,
      }
    {
      modules.push(module.identifier());
    }
  }

  Ok((used_ids, modules))
}

pub fn get_short_module_name(module: &ModuleRef, context: &str) -> String {
  let lib_ident = module.lib_ident(rspack_core::LibIdentOptions { context });
  if let Some(lib_ident) = lib_ident {
    return avoid_number(lib_ident);
  };
  let name_for_condition = module.name_for_condition();
  if let Some(name_for_condition) = name_for_condition {
    return avoid_number(make_paths_relative(context, &name_for_condition).into());
  };
  String::new()
}

pub(crate) fn get_short_module_name_with_graph(
  module: &ModuleRef,
  context: &str,
  module_graph: &ModuleGraph,
) -> String {
  if module.is::<ExternalModule>() {
    let module_identifier = module.identifier();
    let mut requests = module_graph
      .get_incoming_connections(&module_identifier)
      .filter_map(|connection| {
        module_graph
          .dependency_by_id(&connection.dependency_id)
          .as_module_dependency()
      })
      .map(|dependency| dependency.request());
    if let Some(first_request) = requests.next() {
      let mut min_request = first_request;
      let mut has_multiple_requests = false;
      for request in requests {
        has_multiple_requests |= request != first_request;
        min_request = min_request.min(request);
      }
      if has_multiple_requests {
        // External modules are deduplicated by their resolved request. Choose a stable
        // name from all incoming requests instead of the request whose factorization
        // happened to finish first.
        return avoid_number(min_request.into());
      }
    }
  }

  get_short_module_name(module, context)
}

fn avoid_number(name: Cow<'_, str>) -> String {
  if name.len() <= 21 && name.bytes().all(|b| b.is_ascii_digit()) {
    concat_string!("_", name)
  } else {
    name.into_owned()
  }
}

pub fn get_long_module_name(short_name: &str, module: &ModuleRef, context: &str) -> String {
  let full_name = get_full_module_name(module, context);

  format!("{}?{}", short_name, get_hash(full_name, 4))
}

pub fn push_full_module_name(module: &ModuleRef, context: &str, out: &mut String) {
  push_make_paths_relative(context, &module.identifier(), out);
}

pub fn get_full_module_name(module: &ModuleRef, context: &str) -> String {
  make_paths_relative(context, &module.identifier())
}

pub fn get_hash(s: impl Hash, length: usize) -> String {
  let mut hasher = FxHasher::default();
  s.hash(&mut hasher);
  let hash = hasher.finish();
  let mut hash_str = format!("{hash:x}");
  if hash_str.len() > length {
    hash_str.truncate(length);
  }
  hash_str
}

#[allow(clippy::too_many_arguments)]
pub fn assign_deterministic_ids<T>(
  items: Vec<T>,
  get_name: impl for<'b> Fn(&'b T) -> &'b str,
  comparator: impl FnMut(&T, &T) -> Ordering,
  assign_id: impl FnMut(&T, usize) -> bool,
  ranges: &[usize],
  expand_factor: usize,
  extra_space: usize,
  salt: usize,
) {
  let range = get_deterministic_id_range(items.len(), ranges, expand_factor, extra_space);
  assign_deterministic_ids_with_hash(
    items,
    comparator,
    assign_id,
    |item, suffix| get_number_hash_combined(get_name(item), suffix, range),
    salt,
  );
}

pub(crate) fn get_deterministic_id_range(
  item_count: usize,
  ranges: &[usize],
  expand_factor: usize,
  extra_space: usize,
) -> usize {
  let optimal_range = usize::min(item_count * 20 + extra_space, usize::MAX);
  let mut i = 0;
  debug_assert!(!ranges.is_empty());
  let mut range = ranges[i];
  while range < optimal_range {
    i += 1;
    if i < ranges.len() {
      range = usize::min(ranges[i], usize::MAX);
    } else if expand_factor != 0 {
      range = usize::min(range * expand_factor, usize::MAX);
    } else {
      break;
    }
  }
  range
}

pub(crate) fn assign_deterministic_ids_with_hash<T>(
  mut items: Vec<T>,
  comparator: impl FnMut(&T, &T) -> Ordering,
  mut assign_id: impl FnMut(&T, usize) -> bool,
  mut get_id: impl FnMut(&T, u64) -> usize,
  salt: usize,
) {
  items.sort_unstable_by(comparator);

  for item in items {
    // A retry after u32::MAX must also work on 32-bit targets.
    let mut i = salt as u64;
    let mut id = get_id(&item, i);
    while !assign_id(&item, id) {
      i = i.wrapping_add(1);
      id = get_id(&item, i);
    }
  }
}

pub fn assign_ascending_module_ids(
  used_ids: &FxHashSet<String>,
  modules: Vec<&ModuleRef>,
  module_ids: &mut ModuleIdsArtifact,
) {
  let mut next_id = 0;
  let mut assign_id = |module: &ModuleRef| {
    if ChunkGraph::get_module_id(module_ids, module.identifier()).is_none() {
      while used_ids.contains(&next_id.to_string()) {
        next_id += 1;
      }
      ChunkGraph::set_module_id(module_ids, module.identifier(), next_id.to_string().into());
      next_id += 1;
    }
  };
  for module in modules {
    assign_id(module);
  }
}

pub fn compare_modules_by_pre_order_index_or_identifier(
  module_graph: &ModuleGraph,
  a: &Identifier,
  b: &Identifier,
) -> std::cmp::Ordering {
  compare_by_pre_order_index_or_id(
    module_graph.get_pre_order_index(a),
    a,
    module_graph.get_pre_order_index(b),
    b,
  )
}

/// Ordering logic for [`compare_modules_by_pre_order_index_or_identifier`], split
/// out as a pure function so its total-order property is unit-testable without a
/// `ModuleGraph`.
///
/// Must be a *strict total order*: Rust's `sort_unstable_by` aborts the process
/// ("comparison function does not correctly implement a total order") once it
/// detects a violation. The previous form — compare by pre-order index only when
/// BOTH modules have one, else fall back to identifier — is not transitive when
/// the set mixes modules with and without a pre-order index (e.g. under
/// splitChunks / `experiments.layers`, where `get_pre_order_index` is `None` for
/// some modules): a numeric edge and an identifier edge can disagree. Use a single
/// key — pre-order index (missing sorts last via `u32::MAX`) — with the identifier
/// as a deterministic tiebreak.
pub(crate) fn compare_by_pre_order_index_or_id(
  a_index: Option<u32>,
  a_id: &str,
  b_index: Option<u32>,
  b_id: &str,
) -> std::cmp::Ordering {
  compare_numbers(a_index.unwrap_or(u32::MAX), b_index.unwrap_or(u32::MAX))
    .then_with(|| compare_ids(a_id, b_id))
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreOrderIndexOrIdKey {
  pre_order_index: Option<u32>,
  identifier: ModuleIdentifier,
}

impl PreOrderIndexOrIdKey {
  pub(crate) fn new(module_graph: &ModuleGraph, identifier: &ModuleIdentifier) -> Self {
    Self {
      pre_order_index: module_graph.get_pre_order_index(identifier),
      identifier: *identifier,
    }
  }
}

impl PartialEq for PreOrderIndexOrIdKey {
  fn eq(&self, other: &Self) -> bool {
    self.cmp(other).is_eq()
  }
}

impl Eq for PreOrderIndexOrIdKey {}

impl PartialOrd for PreOrderIndexOrIdKey {
  fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for PreOrderIndexOrIdKey {
  fn cmp(&self, other: &Self) -> std::cmp::Ordering {
    compare_by_pre_order_index_or_id(
      self.pre_order_index,
      self.identifier.as_str(),
      other.pre_order_index,
      other.identifier.as_str(),
    )
  }
}

#[allow(clippy::too_many_arguments)]
pub fn get_short_chunk_name(
  chunk: &Chunk,
  chunk_graph: &ChunkGraph,
  context: &str,
  delimiter: &str,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  named_chunk_ids_artifact: &ChunkNamedIdArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ChunkId {
  if let Some(name) = named_chunk_ids_artifact
    .chunk_short_names
    .get(&chunk.ukey())
  {
    return name.clone();
  }

  let modules = chunk_graph
    .get_chunk_root_modules(
      &chunk.ukey(),
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
    .iter()
    .map(|id| {
      module_graph
        .module_by_identifier(id)
        .unwrap_or_else(|| panic!("Module not found {id}"))
    })
    .collect::<Vec<_>>();
  let short_module_names = modules
    .iter()
    .map(|module| {
      let name = get_short_module_name_with_graph(module, context, module_graph);
      request_to_id(&name)
    })
    .collect::<Vec<_>>();

  let mut id_name_hints = Vec::from_iter(chunk.id_name_hints().clone());
  id_name_hints.sort_unstable();

  id_name_hints.extend(short_module_names);
  let chunk_name = id_name_hints
    .iter()
    .filter(|id| !id.is_empty())
    .join(delimiter);

  shorten_long_string(chunk_name, delimiter).into()
}

pub fn shorten_long_string(string: String, delimiter: &str) -> String {
  if string.len() < 100 {
    string
  } else {
    concat_string!(
      &string[..(100 - 6 - delimiter.len())],
      delimiter,
      get_hash(&string, 6)
    )
  }
}

#[allow(clippy::too_many_arguments)]
pub fn get_long_chunk_name(
  chunk: &Chunk,
  chunk_graph: &ChunkGraph,
  context: &str,
  delimiter: &str,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  named_chunk_ids_artifact: &ChunkNamedIdArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> ChunkId {
  if let Some(name) = named_chunk_ids_artifact.chunk_long_names.get(&chunk.ukey()) {
    return name.clone();
  }

  let modules = chunk_graph
    .get_chunk_root_modules(
      &chunk.ukey(),
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
    .iter()
    .map(|id| {
      module_graph
        .module_by_identifier(id)
        .expect("Module not found")
    })
    .collect::<Vec<_>>();

  let short_module_names = modules
    .iter()
    .map(|m| request_to_id(&get_short_module_name_with_graph(m, context, module_graph)))
    .collect::<Vec<_>>();

  let long_module_names = modules
    .iter()
    .map(|m| request_to_id(&get_long_module_name("", m, context)))
    .collect::<Vec<_>>();
  let mut id_name_hints = chunk.id_name_hints().iter().cloned().collect::<Vec<_>>();
  id_name_hints.sort_unstable();

  let chunk_name = {
    id_name_hints.extend(short_module_names);
    id_name_hints.extend(long_module_names);
    id_name_hints.join(delimiter)
  };

  shorten_long_string(chunk_name, delimiter).into()
}

#[allow(clippy::too_many_arguments)]
pub fn get_full_chunk_name(
  chunk: &Chunk,
  chunk_graph: &ChunkGraph,
  chunk_group_by_ukey: &ChunkGroupByUkey,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  side_effects_state_artifact: &SideEffectsStateArtifact,
  context: &str,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Result<String> {
  if let Some(name) = chunk.name() {
    return Ok(name.to_owned());
  }

  let full_module_names = chunk_graph
    .get_chunk_root_modules(
      &chunk.ukey(),
      module_graph,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
    .iter()
    .filter_map(|id| module_graph.module_by_identifier(id))
    .map(|module| get_full_module_name(module, context))
    .collect::<Vec<_>>();

  let name = full_module_names.join(",");
  if !name.is_empty() || chunk.kind() != ChunkKind::Facade {
    return Ok(name);
  }

  let mut group_names = Vec::new();
  for group_ukey in chunk.groups() {
    let group = chunk_group_by_ukey.expect_get(group_ukey);
    if !group.kind.is_entrypoint() || group.get_entrypoint_chunk() != chunk.ukey() {
      continue;
    }

    let mut origins = group
      .origins()
      .iter()
      .map(|origin| {
        (
          origin
            .module
            .map(|module| make_paths_relative(context, module.as_str())),
          origin.loc.as_ref().map(|location| match location {
            DependencyLocation::Real(location) => format!("real:{location}"),
            DependencyLocation::Synthetic(location) => format!("synthetic:{location}"),
          }),
          origin
            .request
            .as_deref()
            .map(|request| make_paths_relative(context, request)),
        )
      })
      .collect::<Vec<_>>();
    origins.sort_unstable();

    if origins.is_empty() {
      return Err(error!(
        "Unable to derive a full name for facade chunk '{:?}': its entrypoint chunk group has no origin",
        chunk.ukey()
      ));
    }

    group_names.push((
      group.is_initial(),
      group.name().map(ToOwned::to_owned),
      origins,
    ));
  }

  if group_names.is_empty() {
    return Err(error!(
      "Unable to derive a full name for facade chunk '{:?}': it has neither a name, root modules, nor an entrypoint origin",
      chunk.ukey()
    ));
  }
  group_names.sort_unstable();

  Ok(format!(
    "facade:{}",
    serde_json::to_string(&group_names).expect("facade origins should be serializable")
  ))
}

pub use rspack_util::identifier::request_to_id;

pub fn get_used_chunk_ids(chunk_by_ukey: &ChunkByUkey) -> FxHashSet<String> {
  let mut used_ids = FxHashSet::default();
  for chunk in chunk_by_ukey.values() {
    if let Some(id) = chunk.id() {
      used_ids.insert(id.to_string());
    }
  }
  used_ids
}

pub fn assign_ascending_chunk_ids(chunks: &[ChunkUkey], chunk_by_ukey: &mut ChunkByUkey) {
  let used_ids = get_used_chunk_ids(chunk_by_ukey);

  let mut next_id = 0;
  if !used_ids.is_empty() {
    for chunk in chunks {
      let chunk = chunk_by_ukey.expect_get_mut(chunk);
      if chunk.id().is_none() {
        while used_ids.contains(&next_id.to_string()) {
          next_id += 1;
        }
        chunk.set_id(next_id.to_string());
        next_id += 1;
      }
    }
  } else {
    for chunk in chunks {
      let chunk = chunk_by_ukey.expect_get_mut(chunk);
      if chunk.id().is_none() {
        chunk.set_id(next_id.to_string());
        next_id += 1;
      }
    }
  }
}

#[derive(Default)]
pub struct NaturalChunkCompareCache<'a> {
  ordered_chunk_modules: FxHashMap<ChunkUkey, Vec<Option<&'a str>>>,
  sorted_chunk_groups: FxHashMap<ChunkUkey, Vec<ChunkGroupUkey>>,
}

fn compare_chunks_by_modules<'a>(
  chunk_graph: &ChunkGraph,
  module_ids: &'a ModuleIdsArtifact,
  a: &Chunk,
  b: &Chunk,
  cache: &mut NaturalChunkCompareCache<'a>,
) -> Ordering {
  let a_ukey = a.ukey();
  let b_ukey = b.ukey();
  cache
    .ordered_chunk_modules
    .entry(a_ukey)
    .or_insert_with(|| {
      chunk_graph
        .get_ordered_chunk_modules_identifier(&a_ukey)
        .into_iter()
        .map(|m| ChunkGraph::get_module_id(module_ids, m).map(|s| s.as_str()))
        .collect_vec()
    });
  cache
    .ordered_chunk_modules
    .entry(b_ukey)
    .or_insert_with(|| {
      chunk_graph
        .get_ordered_chunk_modules_identifier(&b_ukey)
        .into_iter()
        .map(|m| ChunkGraph::get_module_id(module_ids, m).map(|s| s.as_str()))
        .collect_vec()
    });

  let a_modules = cache
    .ordered_chunk_modules
    .get(&a_ukey)
    .expect("should cache ordered chunk modules");
  let b_modules = cache
    .ordered_chunk_modules
    .get(&b_ukey)
    .expect("should cache ordered chunk modules");

  a_modules
    .iter()
    .zip_longest(b_modules.iter())
    .find_map(|pair| match pair {
      Both(a_module_id, b_module_id) => {
        let ordering = compare_ids(
          a_module_id.unwrap_or_default(),
          b_module_id.unwrap_or_default(),
        );
        if ordering != Ordering::Equal {
          return Some(ordering);
        }
        None
      }
      Left(_) => Some(Ordering::Greater),
      Right(_) => Some(Ordering::Less),
    })
    .unwrap_or(Ordering::Equal)
}

fn compare_chunks_by_groups(
  chunk_group_by_ukey: &ChunkGroupByUkey,
  a: &Chunk,
  b: &Chunk,
  cache: &mut NaturalChunkCompareCache<'_>,
) -> Ordering {
  let a_ukey = a.ukey();
  let b_ukey = b.ukey();
  cache.sorted_chunk_groups.entry(a_ukey).or_insert_with(|| {
    a.get_sorted_groups_iter(chunk_group_by_ukey)
      .copied()
      .collect_vec()
  });
  cache.sorted_chunk_groups.entry(b_ukey).or_insert_with(|| {
    b.get_sorted_groups_iter(chunk_group_by_ukey)
      .copied()
      .collect_vec()
  });

  let a_groups = cache
    .sorted_chunk_groups
    .get(&a_ukey)
    .expect("should cache sorted chunk groups");
  let b_groups = cache
    .sorted_chunk_groups
    .get(&b_ukey)
    .expect("should cache sorted chunk groups");

  let groups_ordering = a_groups
    .iter()
    .map(|group| chunk_group_by_ukey.expect_get(group).index)
    .zip_longest(
      b_groups
        .iter()
        .map(|group| chunk_group_by_ukey.expect_get(group).index),
    )
    .find_map(|pair| match pair {
      Both(a_group_index, b_group_index) => {
        let ordering = a_group_index.cmp(&b_group_index);
        if ordering != Ordering::Equal {
          Some(ordering)
        } else {
          None
        }
      }
      Left(_) => Some(Ordering::Greater),
      Right(_) => Some(Ordering::Less),
    })
    .unwrap_or(Ordering::Equal);

  if groups_ordering != Ordering::Equal {
    return groups_ordering;
  }

  let Some(group) = a_groups.first() else {
    return Ordering::Equal;
  };
  let group = chunk_group_by_ukey.expect_get(group);

  let a_in_children = group
    .chunks
    .iter()
    .find_position(|child| **child == a.ukey());
  let b_in_children = group
    .chunks
    .iter()
    .find_position(|child| **child == b.ukey());

  a_in_children.cmp(&b_in_children)
}

pub(crate) fn natural_chunk_comparator(
  compilation: &Compilation,
) -> impl FnMut(&&Chunk, &&Chunk) -> Ordering {
  let mut cache = NaturalChunkCompareCache::default();
  move |a, b| {
    compare_chunks_natural(
      &compilation.runtime_names,
      &compilation.build_chunk_graph_artifact.chunk_graph,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
      &compilation.module_ids_artifact,
      a,
      b,
      &mut cache,
    )
  }
}

pub fn compare_chunks_natural<'a>(
  runtime_names: &rspack_core::RuntimeNames,
  chunk_graph: &ChunkGraph,
  chunk_group_by_ukey: &ChunkGroupByUkey,
  module_ids: &'a ModuleIdsArtifact,
  a: &Chunk,
  b: &Chunk,
  cache: &mut NaturalChunkCompareCache<'a>,
) -> Ordering {
  let name_ordering = compare_ids(a.name().unwrap_or_default(), b.name().unwrap_or_default());
  if name_ordering != Ordering::Equal {
    return name_ordering;
  }

  let runtime_ordering = compare_runtime(a.runtime(), b.runtime(), runtime_names);
  if runtime_ordering != Ordering::Equal {
    return runtime_ordering;
  }

  let modules_ordering = compare_chunks_by_modules(chunk_graph, module_ids, a, b, cache);
  if modules_ordering != Ordering::Equal {
    return modules_ordering;
  }

  compare_chunks_by_groups(chunk_group_by_ukey, a, b, cache)
}
