use std::{
  collections::hash_map::Entry,
  fmt::{self, Display},
};

use itertools::Itertools;
use rspack_cacheable::cacheable;
use rspack_collections::IdentifierMap;
use rspack_error::{Result, error};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::fx_hash::FxIndexSet;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
  Chunk, ChunkGroupByUkey, ChunkGroupUkey, ChunkLoading, ChunkSlotMap, ChunkUkey, Compilation,
  DependencyLocation, DynamicImportFetchPriority, Filename, LibraryOptions, ModuleIdentifier,
  ModuleLayer, PublicPath, WasmLoading,
};

#[derive(Debug, Clone)]
pub struct OriginRecord {
  pub module: Option<ModuleIdentifier>,
  pub loc: Option<DependencyLocation>,
  pub request: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChunkGroup {
  pub ukey: ChunkGroupUkey,
  pub kind: ChunkGroupKind,
  pub chunks: Vec<ChunkUkey>,
  pub index: Option<u32>,
  pub parents: FxHashSet<ChunkGroupUkey>,
  pub(crate) module_pre_order_indices: IdentifierMap<u32>,
  pub(crate) module_post_order_indices: IdentifierMap<u32>,

  // keep order for children
  pub children: FxIndexSet<ChunkGroupUkey>,
  async_entrypoints: FxHashSet<ChunkGroupUkey>,
  // ChunkGroupInfo
  pub(crate) next_pre_order_index: u32,
  pub(crate) next_post_order_index: u32,
  // Entrypoint
  pub(crate) runtime_chunk: Option<ChunkUkey>,
  pub(crate) entrypoint_chunk: Option<ChunkUkey>,
  origins: Vec<OriginRecord>,
  pub(crate) is_over_size_limit: Option<bool>,
  pub(crate) hmr_loading_chunk: Option<ChunkUkey>,
}

/// Chunk groups usually hold a handful of modules, so reserving a small amount of
/// space up front avoids repeated rehashing for the many small groups while the
/// extra memory stays bounded for large ones.
const MODULE_ORDER_INDEX_CAPACITY: usize = 16;

impl Default for ChunkGroup {
  fn default() -> Self {
    Self::new(ChunkGroupKind::Normal {
      options: Default::default(),
    })
  }
}

impl ChunkGroup {
  pub fn ukey(&self) -> ChunkGroupUkey {
    self.ukey
  }

  pub fn new(kind: ChunkGroupKind) -> Self {
    Self {
      ukey: ChunkGroupUkey::new(),
      chunks: vec![],
      module_post_order_indices: IdentifierMap::with_capacity_and_hasher(
        MODULE_ORDER_INDEX_CAPACITY,
        Default::default(),
      ),
      module_pre_order_indices: IdentifierMap::with_capacity_and_hasher(
        MODULE_ORDER_INDEX_CAPACITY,
        Default::default(),
      ),
      parents: Default::default(),
      children: Default::default(),
      async_entrypoints: Default::default(),
      kind,
      next_pre_order_index: 0,
      next_post_order_index: 0,
      runtime_chunk: None,
      entrypoint_chunk: None,
      index: None,
      origins: vec![],
      is_over_size_limit: None,
      hmr_loading_chunk: None,
    }
  }

  pub fn parents_iterable(&self) -> impl Iterator<Item = &ChunkGroupUkey> {
    self.parents.iter()
  }

  pub fn module_pre_order_index(&self, module_identifier: &ModuleIdentifier) -> Option<u32> {
    // A module could split into another ChunkGroup, which doesn't have the module_post_order_indices of the module
    self
      .module_pre_order_indices
      .get(module_identifier)
      .copied()
  }

  pub fn children_iterable(&self) -> impl Iterator<Item = &ChunkGroupUkey> {
    self.children.iter()
  }

  pub fn module_post_order_index(&self, module_identifier: &ModuleIdentifier) -> Option<u32> {
    // A module could split into another ChunkGroup, which doesn't have the module_post_order_indices of the module
    self
      .module_post_order_indices
      .get(module_identifier)
      .copied()
  }

  pub fn get_files(&self, chunk_by_ukey: &ChunkSlotMap<Chunk>) -> Vec<String> {
    self
      .chunks
      .iter()
      .flat_map(|chunk_ukey| chunk_by_ukey.expect_get(chunk_ukey).files().iter().cloned())
      .collect()
  }

  pub(crate) fn connect_chunk(&mut self, chunk: &mut Chunk) {
    self.chunks.push(chunk.ukey());
    chunk.add_group(self.ukey);
  }

  pub fn unshift_chunk(&mut self, chunk: ChunkUkey) -> bool {
    if let Ok(index) = self.chunks.binary_search(&chunk) {
      if index > 0 {
        self.chunks.remove(index);
        self.chunks.insert(0, chunk);
      }
      false
    } else {
      self.chunks.insert(0, chunk);
      true
    }
  }

  pub fn is_initial(&self) -> bool {
    matches!(self.kind, ChunkGroupKind::Entrypoint { initial, .. } if initial)
  }

  /// Chunks requested by an import, in loading order.
  pub fn get_loading_chunks<'a>(
    &'a self,
    compilation: &'a Compilation,
  ) -> impl DoubleEndedIterator<Item = &'a Chunk> {
    let graph = &compilation.build_chunk_graph_artifact;
    self.loading_chunks_with(&graph.chunk_graph.chunks, move |chunk| {
      graph.is_runtime_chunk(chunk)
    })
  }

  fn loading_chunks_with<'a>(
    &'a self,
    chunk_by_ukey: &'a ChunkSlotMap<Chunk>,
    has_runtime: impl Fn(&Chunk) -> bool + 'a,
  ) -> impl DoubleEndedIterator<Item = &'a Chunk> {
    self
      .chunks
      .iter()
      .map(move |key| chunk_by_ukey.expect_get(key))
      .filter(move |chunk| !has_runtime(chunk) && chunk.id().is_some())
  }

  /// The last chunk can represent the group unless it also represents a different
  /// loading plan. Ambiguous groups keep their explicit chunk lists in codegen.
  pub fn get_hmr_loading_chunk<'a>(&'a self, compilation: &'a Compilation) -> Option<&'a Chunk> {
    let ukey = self.hmr_loading_chunk?;
    Some(
      compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .chunks
        .expect_get(&ukey),
    )
  }

  pub(crate) fn collect_runtime_chunks(
    chunk_group_by_ukey: &ChunkGroupByUkey,
    chunk_by_ukey: &ChunkSlotMap<Chunk>,
  ) -> FxHashSet<ChunkUkey> {
    chunk_group_by_ukey
      .values()
      .filter(|group| group.kind.is_entrypoint())
      .filter_map(|group| {
        let runtime_chunk = group.get_runtime_chunk(chunk_group_by_ukey);
        chunk_by_ukey
          .get(&runtime_chunk)
          .is_some_and(|chunk| chunk.groups().contains(&group.ukey))
          .then_some(runtime_chunk)
      })
      .collect()
  }

  pub(crate) fn assign_hmr_loading_chunks(
    chunk_group_by_ukey: &mut ChunkGroupByUkey,
    chunk_by_ukey: &ChunkSlotMap<Chunk>,
    runtime_chunks: &FxHashSet<ChunkUkey>,
  ) {
    let has_runtime = |chunk: &Chunk| runtime_chunks.contains(&chunk.ukey());

    let mut representatives: FxHashMap<ChunkUkey, Option<&ChunkGroup>> = FxHashMap::default();
    let mut candidates = Vec::new();
    for group in chunk_group_by_ukey.values() {
      if group.kind.get_normal_options().is_none() {
        continue;
      }
      let Some(last) = group
        .loading_chunks_with(chunk_by_ukey, &has_runtime)
        .next_back()
        .map(Chunk::ukey)
      else {
        continue;
      };
      candidates.push((group.ukey, last));
      match representatives.entry(last) {
        Entry::Vacant(entry) => {
          entry.insert(Some(group));
        }
        Entry::Occupied(mut entry) => {
          if let Some(representative) = entry.get()
            && !representative
              .loading_chunks_with(chunk_by_ukey, &has_runtime)
              .map(Chunk::ukey)
              .eq(
                group
                  .loading_chunks_with(chunk_by_ukey, &has_runtime)
                  .map(Chunk::ukey),
              )
          {
            entry.insert(None);
          }
        }
      }
    }
    let assigned: FxHashMap<ChunkGroupUkey, ChunkUkey> = candidates
      .into_iter()
      .filter(|(_, last)| representatives[last].is_some())
      .collect();

    for group in chunk_group_by_ukey.values_mut() {
      group.hmr_loading_chunk = assigned.get(&group.ukey).copied();
    }
  }

  pub fn set_runtime_chunk(&mut self, chunk_ukey: ChunkUkey) {
    self.runtime_chunk = Some(chunk_ukey);
  }

  pub fn get_runtime_chunk(&self, chunk_group_by_ukey: &ChunkGroupByUkey) -> ChunkUkey {
    match self.kind {
      ChunkGroupKind::Entrypoint { .. } => self.runtime_chunk.unwrap_or_else(|| {
        for parent in self.parents_iterable() {
          let parent = chunk_group_by_ukey.expect_get(parent);
          if matches!(parent.kind, ChunkGroupKind::Entrypoint { .. }) {
            return parent.get_runtime_chunk(chunk_group_by_ukey);
          }
        }
        panic!(
          "Entrypoint({:?}) should set_runtime_chunk at build_chunk_graph before get_runtime_chunk",
          self.name()
        )
      }),
      ChunkGroupKind::Normal { .. } => {
        unreachable!("Normal chunk group doesn't have runtime chunk")
      }
    }
  }

  pub fn set_entrypoint_chunk(&mut self, chunk_ukey: ChunkUkey) {
    self.entrypoint_chunk = Some(chunk_ukey);
  }

  /// An empty entry Chunk may have been removed after an entry failed to resolve.
  pub fn is_entrypoint_chunk(&self, chunk_ukey: &ChunkUkey) -> bool {
    self.entrypoint_chunk.as_ref() == Some(chunk_ukey)
  }

  pub fn get_entrypoint_chunk(&self) -> ChunkUkey {
    match self.kind {
      ChunkGroupKind::Entrypoint { .. } => self
        .entrypoint_chunk
        .expect("EntryPoint runtime chunk not set"),
      ChunkGroupKind::Normal { .. } => {
        unreachable!("Normal chunk group doesn't have runtime chunk")
      }
    }
  }

  pub fn add_async_entrypoint(&mut self, async_entrypoint: ChunkGroupUkey) -> bool {
    self.async_entrypoints.insert(async_entrypoint)
  }

  pub fn async_entrypoints_iterable(&self) -> impl Iterator<Item = &ChunkGroupUkey> {
    self.async_entrypoints.iter()
  }

  pub fn ancestors(&self, chunk_group_by_ukey: &ChunkGroupByUkey) -> FxHashSet<ChunkGroupUkey> {
    let mut queue = vec![];
    let mut ancestors = FxHashSet::default();

    queue.extend(self.parents.iter().copied());

    while let Some(chunk_group_ukey) = queue.pop() {
      if ancestors.contains(&chunk_group_ukey) {
        continue;
      }
      ancestors.insert(chunk_group_ukey);
      let chunk_group = chunk_group_by_ukey.expect_get(&chunk_group_ukey);
      for parent in &chunk_group.parents {
        queue.push(*parent);
      }
    }

    ancestors
  }

  pub fn insert_chunk(&mut self, chunk: ChunkUkey, before: ChunkUkey) -> bool {
    let old_idx = self.chunks.iter().position(|ukey| *ukey == chunk);
    let idx = self
      .chunks
      .iter()
      .position(|ukey| *ukey == before)
      .expect("before chunk not found");

    if let Some(old_idx) = old_idx
      && old_idx > idx
    {
      self.chunks.remove(old_idx);
      self.chunks.insert(idx, chunk);
    } else if old_idx.is_none() {
      self.chunks.insert(idx, chunk);
      return true;
    }

    false
  }

  pub fn remove_chunk(&mut self, chunk: &ChunkUkey) -> bool {
    if self.runtime_chunk == Some(*chunk) {
      self.runtime_chunk = None;
    }
    if self.entrypoint_chunk == Some(*chunk) {
      self.entrypoint_chunk = None;
    }
    let idx = self.chunks.iter().position(|ukey| ukey == chunk);
    if let Some(idx) = idx {
      self.chunks.remove(idx);
      return true;
    }

    false
  }

  pub fn replace_chunk(&mut self, old_chunk: &ChunkUkey, new_chunk: &ChunkUkey) -> bool {
    if let Some(runtime_chunk) = self.runtime_chunk
      && runtime_chunk == *old_chunk
    {
      self.runtime_chunk = Some(*new_chunk);
    }

    if let Some(entry_point_chunk) = self.entrypoint_chunk
      && entry_point_chunk == *old_chunk
    {
      self.entrypoint_chunk = Some(*new_chunk);
    }

    match self.chunks.iter().position(|x| x == old_chunk) {
      // when old_chunk doesn't exist
      None => false,
      // when old_chunk exists
      Some(old_idx) => {
        match self.chunks.iter().position(|x| x == new_chunk) {
          // when new_chunk doesn't exist
          None => {
            self.chunks[old_idx] = *new_chunk;
            true
          }
          // when new_chunk exists
          Some(new_idx) => {
            if new_idx < old_idx {
              self.chunks.remove(old_idx);
              true
            } else if new_idx != old_idx {
              self.chunks[old_idx] = *new_chunk;
              self.chunks.remove(new_idx);
              true
            } else {
              false
            }
          }
        }
      }
    }
  }

  pub fn id(&self, compilation: &Compilation) -> String {
    self
      .chunks
      .iter()
      .filter_map(|chunk| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .chunks
          .get(chunk)
          .and_then(|item| item.id())
      })
      .join("+")
  }

  pub fn name(&self) -> Option<&str> {
    match &self.kind {
      ChunkGroupKind::Entrypoint { options, .. } => options.name.as_deref(),
      ChunkGroupKind::Normal { options } => options.name.as_deref(),
    }
  }

  pub fn add_child(&mut self, child_group: ChunkGroupUkey) -> bool {
    let size = self.children.len();
    self.children.insert(child_group);
    size != self.children.len()
  }

  pub fn add_parent(&mut self, parent_group: ChunkGroupUkey) -> bool {
    self.parents.insert(parent_group)
  }

  pub fn add_origin(
    &mut self,
    module_id: Option<ModuleIdentifier>,
    loc: Option<DependencyLocation>,
    request: Option<String>,
  ) {
    self.origins.push(OriginRecord {
      module: module_id,
      loc,
      request,
    });
  }

  pub fn origins(&self) -> &[OriginRecord] {
    &self.origins
  }

  pub fn set_is_over_size_limit(&mut self, v: bool) {
    self.is_over_size_limit = Some(v);
  }
}

#[derive(Debug, Clone)]
pub enum ChunkGroupKind {
  Entrypoint {
    initial: bool,
    options: Box<EntryOptions>,
  },
  Normal {
    options: ChunkGroupOptions,
  },
}

impl ChunkGroupKind {
  pub fn new_entrypoint(initial: bool, options: Box<EntryOptions>) -> Self {
    Self::Entrypoint { initial, options }
  }

  pub fn is_entrypoint(&self) -> bool {
    matches!(self, Self::Entrypoint { .. })
  }

  pub fn get_entry_options(&self) -> Option<&EntryOptions> {
    match self {
      ChunkGroupKind::Entrypoint { options, .. } => Some(options),
      ChunkGroupKind::Normal { .. } => None,
    }
  }

  pub fn get_normal_options(&self) -> Option<&ChunkGroupOptions> {
    match self {
      ChunkGroupKind::Entrypoint { .. } => None,
      ChunkGroupKind::Normal { options, .. } => Some(options),
    }
  }

  pub fn name(&self) -> Option<&str> {
    match self {
      ChunkGroupKind::Entrypoint { options, .. } => options.name.as_deref(),
      ChunkGroupKind::Normal { options } => options.name.as_deref(),
    }
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryRuntime {
  String(String),
  #[default]
  False,
}

impl From<&str> for EntryRuntime {
  fn from(value: &str) -> Self {
    Self::String(value.to_owned())
  }
}

impl From<String> for EntryRuntime {
  fn from(value: String) -> Self {
    Self::String(value)
  }
}

impl EntryRuntime {}

impl RspackHash for EntryRuntime {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      EntryRuntime::String(s) => s.hash(state),
      EntryRuntime::False => "false".hash(state),
    }
  }
}

impl Display for EntryRuntime {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      EntryRuntime::String(s) => f.write_str(s),
      EntryRuntime::False => f.write_str("false"),
    }
  }
}

// pub type EntryRuntime = String;
#[cacheable]
#[derive(Debug, Default, Clone, Hash, PartialEq, Eq, rspack_hash::RspackHash)]
pub struct EntryOptions {
  pub name: Option<String>,
  pub runtime: Option<EntryRuntime>,
  /// Browser worker entry; Node workers retain module-factory top-level `this`.
  pub worker: Option<bool>,
  pub worklet: Option<bool>,
  pub chunk_loading: Option<ChunkLoading>,
  pub wasm_loading: Option<WasmLoading>,
  pub async_chunks: Option<bool>,
  pub public_path: Option<PublicPath>,
  pub base_uri: Option<String>,
  pub filename: Option<Filename>,
  pub library: Option<LibraryOptions>,
  pub depend_on: Option<Vec<String>>,
  pub layer: Option<ModuleLayer>,
}

impl EntryOptions {
  pub fn merge(&mut self, other: EntryOptions) -> Result<()> {
    macro_rules! merge_field {
      ($field:ident) => {
        if Self::should_merge_field(
          self.$field.as_ref(),
          other.$field.as_ref(),
          stringify!($field),
        )? {
          self.$field = other.$field;
        }
      };
    }
    merge_field!(name);
    merge_field!(runtime);
    merge_field!(worker);
    merge_field!(worklet);
    merge_field!(chunk_loading);
    merge_field!(wasm_loading);
    merge_field!(async_chunks);
    merge_field!(public_path);
    merge_field!(base_uri);
    merge_field!(filename);
    merge_field!(library);
    merge_field!(depend_on);
    merge_field!(layer);
    Ok(())
  }

  fn should_merge_field<T: Eq + fmt::Debug>(
    a: Option<&T>,
    b: Option<&T>,
    key: &str,
  ) -> Result<bool> {
    match (a, b) {
      (Some(a), Some(b)) if a != b => {
        Err(error!("Conflicting entry option {key} = ${a:?} vs ${b:?}"))
      }
      (None, Some(_)) => Ok(true),
      _ => Ok(false),
    }
  }
}

#[derive(Debug, Hash, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChunkGroupOrderKey {
  Preload,
  Prefetch,
}

impl Display for ChunkGroupOrderKey {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      ChunkGroupOrderKey::Preload => "preload",
      ChunkGroupOrderKey::Prefetch => "prefetch",
    })
  }
}

#[cacheable]
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, rspack_hash::RspackHash)]
pub struct ChunkGroupOptions {
  pub name: Option<String>,
  pub preload_order: Option<i32>,
  pub prefetch_order: Option<i32>,
  pub fetch_priority: Option<DynamicImportFetchPriority>,
}

impl ChunkGroupOptions {
  pub fn new(
    name: Option<String>,
    preload_order: Option<i32>,
    prefetch_order: Option<i32>,
    fetch_priority: Option<DynamicImportFetchPriority>,
  ) -> Self {
    Self {
      name,
      preload_order,
      prefetch_order,
      fetch_priority,
    }
  }
  pub fn name_optional(mut self, name: Option<String>) -> Self {
    self.name = name;
    self
  }
}

#[cacheable]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupOptions {
  Entrypoint(Box<EntryOptions>),
  ChunkGroup(ChunkGroupOptions),
}

impl RspackHash for GroupOptions {
  fn hash(&self, state: &mut RspackHasher) {
    match self {
      GroupOptions::Entrypoint(options) => {
        "entrypoint".hash(state);
        options.hash(state);
      }
      GroupOptions::ChunkGroup(options) => {
        "chunk-group".hash(state);
        options.hash(state);
      }
    }
  }
}

impl GroupOptions {
  pub fn name(&self) -> Option<&str> {
    match self {
      Self::Entrypoint(e) => e.name.as_deref(),
      Self::ChunkGroup(n) => n.name.as_deref(),
    }
  }

  pub fn entry_options(&self) -> Option<&EntryOptions> {
    match self {
      GroupOptions::Entrypoint(e) => Some(e),
      GroupOptions::ChunkGroup(_) => None,
    }
  }

  pub fn normal_options(&self) -> Option<&ChunkGroupOptions> {
    match self {
      GroupOptions::Entrypoint(_) => None,
      GroupOptions::ChunkGroup(e) => Some(e),
    }
  }
}
