use std::cmp::{Ordering, Reverse};

use itertools::Itertools;
use rspack_collections::Identifier;
use rspack_util::{comparators::compare_ids, sort::SortExt};

use crate::{
  ChunkGraph, ChunkGroupByUkey, ChunkGroupUkey, ChunkUkey, Compilation, ConcatenatedModule,
  ModuleGraph, ModuleIdentifier,
};
#[cfg(allocative)]
mod allocative_count_labels;
#[cfg(feature = "codspeed")]
mod codspeed;
mod comment;
mod compile_boolean_matcher;
mod concatenated_module_visitor;
mod concatenation_scope;
mod extract_source_map;
mod extract_url_and_global;
mod fast_actions;
mod file_counter;
mod find_graph_roots;
mod freeze_lock;
mod fs_trim;
pub mod incremental_info;
mod steal_cell;
pub use fs_trim::*;
mod identifier;
mod memory_gc;
mod module_rules;
mod property_access;
mod property_name;
mod remove_bom;
mod runtime;
mod source;
mod source_size_cache;
pub mod task_loop;
mod to_path;
mod topological_sort;
pub use compile_boolean_matcher::*;
pub use concatenated_module_visitor::*;
pub use concatenation_scope::*;
pub use freeze_lock::{FreezeLock, FreezeReadGuard};
pub use memory_gc::MemoryGCStorage;
pub use rspack_parallel::RayonConsumer;
pub use steal_cell::StealCell;

#[cfg(feature = "codspeed")]
pub use self::codspeed::*;
pub use self::{
  comment::*, extract_source_map::*, extract_url_and_global::*, fast_actions::*,
  file_counter::FileCounter, find_graph_roots::*, identifier::*, module_rules::*,
  property_access::*, property_name::*, remove_bom::*, runtime::*, source::*, source_size_cache::*,
  to_path::to_path, topological_sort::*,
};

/// join string component in a more human readable way
/// e.g.
/// ```
/// use rspack_core::join_string_component;
/// assert_eq!(
///   "a, b and c",
///   join_string_component(vec!["a".to_string(), "b".to_string(), "c".to_string()])
/// );
/// assert_eq!(
///   "a and b",
///   join_string_component(vec!["a".to_string(), "b".to_string(),])
/// );
/// ```
pub fn join_string_component(mut components: Vec<String>) -> String {
  match components.len() {
    0 => String::new(),
    1 => std::mem::take(&mut components[0]),
    2 => {
      format!("{} and {}", components[0], components[1])
    }
    _ => {
      let prefix = &components[0..components.len() - 1];
      format!(
        "{} and {}",
        prefix.join(", "),
        components[components.len() - 1]
      )
    }
  }
}

pub fn sort_group_by_index(
  ukey_a: &ChunkGroupUkey,
  ukey_b: &ChunkGroupUkey,
  chunk_group_by_ukey: &ChunkGroupByUkey,
) -> Ordering {
  let index_a = chunk_group_by_ukey.expect_get(ukey_a).index;
  let index_b = chunk_group_by_ukey.expect_get(ukey_b).index;
  match index_a {
    None => match index_b {
      None => Ordering::Equal,
      Some(_) => Ordering::Greater,
    },
    Some(index_a) => match index_b {
      None => Ordering::Less,
      Some(index_b) => index_a.cmp(&index_b),
    },
  }
}

pub fn compare_chunk_group(
  ukey_a: &ChunkGroupUkey,
  ukey_b: &ChunkGroupUkey,
  compilation: &Compilation,
) -> Ordering {
  let chunks_a = &compilation
    .build_chunk_graph_artifact
    .chunk_group_by_ukey
    .expect_get(ukey_a)
    .chunks;
  let chunks_b = &compilation
    .build_chunk_graph_artifact
    .chunk_group_by_ukey
    .expect_get(ukey_b)
    .chunks;
  match chunks_a.len().cmp(&chunks_b.len()) {
    Ordering::Less => Ordering::Greater,
    Ordering::Greater => Ordering::Less,
    Ordering::Equal => compare_chunks_iterables(
      &compilation.build_chunk_graph_artifact.chunk_graph,
      compilation.get_module_graph(),
      chunks_a,
      chunks_b,
    ),
  }
}

pub fn compare_modules_by_identifier(a: &Identifier, b: &Identifier) -> std::cmp::Ordering {
  compare_ids(a, b)
}

/// Precomputed comparison key for [`compare_chunks_with_graph`].
///
/// Computing this once per chunk avoids repeatedly collecting and sorting the
/// chunk's module identifiers inside the sort comparator.
pub struct CachedChunkCompareKey {
  len: usize,
  modules: Vec<ModuleIdentifier>,
}

impl CachedChunkCompareKey {
  pub fn new(chunk_graph: &ChunkGraph, module_graph: &ModuleGraph, chunk: &ChunkUkey) -> Self {
    let mut modules = chunk_graph.get_ordered_chunk_modules_identifier(chunk);
    let len = modules.len();
    modules.retain(|module_id| module_graph.module_by_identifier(module_id).is_some());
    Self { len, modules }
  }
}

impl PartialEq for CachedChunkCompareKey {
  fn eq(&self, other: &Self) -> bool {
    self.cmp(other) == Ordering::Equal
  }
}

impl Eq for CachedChunkCompareKey {}

impl PartialOrd for CachedChunkCompareKey {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for CachedChunkCompareKey {
  fn cmp(&self, other: &Self) -> Ordering {
    match self.len.cmp(&other.len) {
      Ordering::Less => Ordering::Greater,
      Ordering::Greater => Ordering::Less,
      Ordering::Equal => compare_module_iterables(&self.modules, &other.modules),
    }
  }
}

/// Precomputed comparison key for [`compare_chunk_group`].
///
/// Each chunk in the group is keyed once, so sorting chunk groups does not
/// repeatedly allocate and sort chunk module lists inside comparisons.
struct CachedChunkGroupCompareKey {
  chunks: Vec<CachedChunkCompareKey>,
}

impl CachedChunkGroupCompareKey {
  fn new(
    chunk_group_by_ukey: &ChunkGroupByUkey,
    chunk_graph: &ChunkGraph,
    module_graph: &ModuleGraph,
    group_ukey: &ChunkGroupUkey,
  ) -> Self {
    let chunks = chunk_group_by_ukey
      .expect_get(group_ukey)
      .chunks
      .iter()
      .map(|chunk| CachedChunkCompareKey::new(chunk_graph, module_graph, chunk))
      .collect();
    Self { chunks }
  }
}

impl PartialEq for CachedChunkGroupCompareKey {
  fn eq(&self, other: &Self) -> bool {
    self.cmp(other) == Ordering::Equal
  }
}

impl Eq for CachedChunkGroupCompareKey {}

impl PartialOrd for CachedChunkGroupCompareKey {
  fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
    Some(self.cmp(other))
  }
}

impl Ord for CachedChunkGroupCompareKey {
  fn cmp(&self, other: &Self) -> Ordering {
    match self.chunks.len().cmp(&other.chunks.len()) {
      Ordering::Less => Ordering::Greater,
      Ordering::Greater => Ordering::Less,
      Ordering::Equal => self
        .chunks
        .iter()
        .zip(&other.chunks)
        .find_map(|(a, b)| {
          let ordering = a.cmp(b);
          (ordering != Ordering::Equal).then_some(ordering)
        })
        .unwrap_or(Ordering::Equal),
    }
  }
}

/// Stable-sorts rows by chunk group order, breaking ties with
/// [`compare_chunk_group`] using precomputed comparison keys.
///
/// `order_and_group` returns the row's order and the chunk group used to break
/// ties. Rows in the same order run with the same tie-break group keep their
/// relative order.
pub fn sort_chunk_groups_by_order<T>(
  rows: &mut [T],
  order_and_group: impl Fn(&T) -> (i32, ChunkGroupUkey),
  chunk_group_by_ukey: &ChunkGroupByUkey,
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
) {
  if rows.len() < 2 {
    return;
  }

  rows.sort_stable_by_key(|row| Reverse(order_and_group(row).0));
  for run in rows.chunk_by_mut(|a, b| order_and_group(a).0 == order_and_group(b).0) {
    if run.len() < 2 {
      continue;
    }
    let first_group = order_and_group(&run[0]).1;
    if run.iter().all(|row| order_and_group(row).1 == first_group) {
      continue;
    }
    run.sort_cached_key(|row| {
      CachedChunkGroupCompareKey::new(
        chunk_group_by_ukey,
        chunk_graph,
        module_graph,
        &order_and_group(row).1,
      )
    });
  }
}

/// # Returns
/// - `Some(String)` if a hashbang is found in the module's build_info extras
/// - `None` if no hashbang is present or the module doesn't exist
pub fn get_module_hashbang(
  module_graph: &ModuleGraph,
  module_id: &ModuleIdentifier,
) -> Option<String> {
  let module = module_graph.module_by_identifier(module_id)?;

  let build_info =
    if let Some(concatenated_module) = module.as_any().downcast_ref::<ConcatenatedModule>() {
      // For concatenated modules, get the root module's build_info
      let root_module_id = concatenated_module.get_root();
      module_graph
        .module_by_identifier(&root_module_id)
        .map_or_else(|| module.build_info(), |m| m.build_info())
    } else {
      module.build_info()
    };

  build_info
    .extras
    .get_str("hashbang")
    .map(|s| s.into_owned())
}

/// # Returns
/// - `Some(Vec<String>)` if directives are found in the module's build_info extras
/// - `None` if no directives are present or the module doesn't exist
pub fn get_module_directives(
  module_graph: &ModuleGraph,
  module_id: &ModuleIdentifier,
) -> Option<Vec<String>> {
  let module = module_graph.module_by_identifier(module_id)?;

  let build_info =
    if let Some(concatenated_module) = module.as_any().downcast_ref::<ConcatenatedModule>() {
      // For concatenated modules, get the root module's build_info
      let root_module_id = concatenated_module.get_root();
      module_graph
        .module_by_identifier(&root_module_id)
        .map_or_else(|| module.build_info(), |m| m.build_info())
    } else {
      module.build_info()
    };

  build_info
    .extras
    .deserialize::<Vec<String>>("react_directives")
}

pub fn compare_module_iterables(modules_a: &[Identifier], modules_b: &[Identifier]) -> Ordering {
  let mut a_iter = modules_a.iter();
  let mut b_iter = modules_b.iter();
  loop {
    match (a_iter.next(), b_iter.next()) {
      (None, None) => return Ordering::Equal,
      (None, Some(_)) => return Ordering::Greater,
      (Some(_), None) => return Ordering::Less,
      (Some(a_item), Some(b_item)) => {
        let res = compare_modules_by_identifier(a_item, b_item);
        if res != Ordering::Equal {
          return res;
        }
      }
    }
  }
}

pub fn compare_chunks_iterables(
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
  a: &[ChunkUkey],
  b: &[ChunkUkey],
) -> Ordering {
  let mut a_iter = a.iter();
  let mut b_iter = b.iter();
  loop {
    match (a_iter.next(), b_iter.next()) {
      (None, None) => return Ordering::Equal,
      (None, Some(_)) => return Ordering::Greater,
      (Some(_), None) => return Ordering::Less,
      (Some(a_item), Some(b_item)) => {
        let res = compare_chunks_with_graph(chunk_graph, module_graph, a_item, b_item);
        if res != Ordering::Equal {
          return res;
        }
      }
    }
  }
}

pub fn compare_chunks_with_graph(
  chunk_graph: &ChunkGraph,
  module_graph: &ModuleGraph,
  chunk_a_ukey: &ChunkUkey,
  chunk_b_ukey: &ChunkUkey,
) -> Ordering {
  let modules_a = chunk_graph.get_ordered_chunk_modules_identifier(chunk_a_ukey);
  let modules_b = chunk_graph.get_ordered_chunk_modules_identifier(chunk_b_ukey);
  if modules_a.len() > modules_b.len() {
    return Ordering::Less;
  }
  if modules_a.len() < modules_b.len() {
    return Ordering::Greater;
  }

  let modules_a = modules_a
    .into_iter()
    .filter(|module_id| module_graph.module_by_identifier(module_id).is_some())
    .collect_vec();
  let modules_b = modules_b
    .into_iter()
    .filter(|module_id| module_graph.module_by_identifier(module_id).is_some())
    .collect_vec();
  compare_module_iterables(&modules_a, &modules_b)
}

#[cfg(allocative)]
pub fn snapshot_allocative(name: &str, compiler: &crate::Compiler) -> rspack_error::Result<()> {
  use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
  };

  use rspack_error::ToStringResultToRspackResultExt;
  use rspack_paths::{AssertUtf8, Utf8PathBuf as PathBuf};
  use rspack_util::rspack_allocative;

  static COUNT: AtomicUsize = AtomicUsize::new(0);
  let Some(dir) = std::env::var_os("RSPACK_ALLOCATIVE_DIR") else {
    return Ok(());
  };
  let dir = PathBuf::from(dir.assert_utf8());
  std::fs::create_dir_all(&dir).to_rspack_result()?;
  let snapshot = format!("{}-{name}", COUNT.fetch_add(1, Ordering::Relaxed));
  let mut builder = rspack_allocative::FlameGraphBuilder::with_shared_ownership();
  builder.visit_root(compiler);
  builder.visit_global_roots();
  // Ustr handles borrow process-global interned strings. Charge the pool once
  // under its real owner, rather than once for each module/dependency handle.
  struct UstrStringArena;
  impl rspack_allocative::Allocative for UstrStringArena {
    fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
      let used = ustr::total_allocated();
      let capacity = ustr::total_capacity();
      let mut root = visitor.enter(rspack_allocative::Key::new("GlobalUstrStringArena"), 0);
      let mut arena = root.enter_unique(rspack_allocative::Key::new("arena"), 0);
      arena.visit_simple(rspack_allocative::Key::new("used"), used);
      arena.visit_simple(
        rspack_allocative::Key::new("unused_capacity"),
        capacity.saturating_sub(used),
      );
      arena.exit();
      root.exit();
    }
  }
  builder.visit_root(&UstrStringArena);
  let output = builder.finish();
  std::fs::write(
    dir.join(format!("{snapshot}.allocative")),
    output.flamegraph().write(),
  )
  .to_rspack_result()?;
  std::fs::write(
    dir.join(format!("{snapshot}.warnings.txt")),
    output.warnings(),
  )
  .to_rspack_result()?;

  // Cardinalities are measured independently from byte weights. Do not count hooks,
  // references, or flamegraph frames as module/dependency objects.
  let metadata = serde_json::json!({
    "snapshot": snapshot,
    "represented_bytes": output.flamegraph().total_size(),
    "shared_ownership": "first encountered owner; later references and cycles are deduplicated",
    "ustr_global_entries": ustr::num_entries(),
    "ustr_arena_used_bytes": ustr::total_allocated(),
    "ustr_arena_capacity_bytes": ustr::total_capacity(),
    "limits": ["Not RSS or peak heap usage", "Container allocator metadata and private hash-table overhead are not fully represented", "Ustr pool hash-index overhead and unreachable global interner entries outside the Ustr arena are not represented", "See warnings for inaccessible external state"]
  });
  std::fs::write(
    dir.join(format!("{snapshot}.metadata.json")),
    serde_json::to_vec_pretty(&metadata).to_rspack_result()?,
  )
  .to_rspack_result()?;
  let graph = compiler.compilation.get_module_graph();
  let mut populations: BTreeMap<Vec<String>, usize> = BTreeMap::new();
  for (_, module) in graph.modules() {
    *populations
      .entry(vec![
        "Compiler".into(),
        "Compilation".into(),
        "modules".into(),
        match module.module_type() {
          crate::ModuleType::Custom(name) => {
            allocative_count_labels::custom_module_type_label(name.as_str())
          }
          module_type => module_type.to_string(),
        },
      ])
      .or_default() += 1;
  }
  for (_, dependency) in graph.dependencies() {
    *populations
      .entry(vec![
        "Compiler".into(),
        "Compilation".into(),
        "dependencies".into(),
        format!("{:?}", dependency.dependency_type()),
      ])
      .or_default() += 1;
  }
  // An empty graph is a measured zero, not an unavailable population report.
  if populations.is_empty() {
    for population in ["modules", "dependencies"] {
      populations.insert(
        vec!["Compiler".into(), "Compilation".into(), population.into()],
        0,
      );
    }
  }
  let counts: Vec<_> = populations.into_iter().map(|(path, count)| serde_json::json!({
    "path": path, "count": count, "basis": "live entries in the current compilation module graph"
  })).collect();
  let report = serde_json::json!({
    "snapshot": snapshot,
    "unit": "entries",
    "scope": "Current compilation after cache finalization and before compiler drop; module and dependency graph entries grouped by type",
    "counts": counts
  });
  std::fs::write(
    dir.join(format!("{snapshot}.counts.json")),
    serde_json::to_vec_pretty(&report).to_rspack_result()?,
  )
  .to_rspack_result()?;
  Ok(())
}
