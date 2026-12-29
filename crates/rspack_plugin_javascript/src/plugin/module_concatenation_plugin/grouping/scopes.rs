//! A chunk is a single physical copy. Two copies that can run in the same
//! runtime must use the same factory, including through transitive overlap.

use std::borrow::Cow;

use rspack_core::{ChunkByUkey, Compilation, RuntimeSpec};
use rustc_hash::FxHashMap;

use super::{Candidates, ChunkSet, SharedGroups, Vertex, same_chunks};

type RuntimeName = <RuntimeSpec as IntoIterator>::Item;

pub(super) struct Scope<'a> {
  pub vertex: Vertex,
  pub chunks: ChunkSet,
  pub runtime: Cow<'a, RuntimeSpec>,
}

/// Disjoint runtime components of a single group root. The runtime index
/// serves both incoming edge dispatch and lookup of an importer's copy.
pub(super) struct Partition<'a> {
  pub scopes: Vec<Scope<'a>>,
  pub by_runtime: FxHashMap<RuntimeName, usize>,
}

impl<'a> Partition<'a> {
  // The first scope always reuses the original module's vertex.
  pub fn module(&self) -> u32 {
    self.scopes[0].vertex
  }

  pub fn public_scopes<'b>(&'b self, owners: &'b [Vertex]) -> impl Iterator<Item = &'b Scope<'a>> {
    self
      .scopes
      .iter()
      .filter(|scope| owners[scope.vertex as usize] == scope.vertex)
  }

  fn split(module: u32, chunks: &ChunkSet, by_key: &'a ChunkByUkey) -> Option<Self> {
    let runtime = |key| by_key.expect_get(key).runtime();
    let mut scopes = Vec::<Scope>::new();
    let mut by_runtime = FxHashMap::default();

    if chunks.iter().all(|key| runtime(key).len() == 1) {
      // The common case has no overlapping sets to merge.
      for key in chunks {
        let spec = runtime(key);
        let name = *spec.iter().next().expect("one runtime");
        let slot = *by_runtime.entry(name).or_insert_with(|| {
          scopes.push(Scope {
            vertex: module,
            chunks: ChunkSet::default(),
            runtime: Cow::Borrowed(spec),
          });
          scopes.len() - 1
        });
        scopes[slot].chunks.insert(*key);
      }
    } else {
      for key in chunks {
        let spec = runtime(key);
        if spec.is_empty() {
          return None;
        }
        if let Some(scope) = scopes
          .iter_mut()
          .find(|scope| spec.is_subset(&scope.runtime))
        {
          scope.chunks.insert(*key);
          continue;
        }
        // Components are pairwise disjoint. Only the new chunk can connect
        // two existing components, so one scan closes the union.
        let mut merged = Scope {
          vertex: module,
          chunks: ChunkSet::default(),
          runtime: Cow::Borrowed(spec),
        };
        merged.chunks.insert(*key);
        scopes.retain(|scope| {
          if spec.is_disjoint(&scope.runtime) {
            return true;
          }
          merged.runtime.to_mut().extend(&scope.runtime);
          merged.chunks.extend(scope.chunks.iter().copied());
          false
        });
        scopes.push(merged);
      }
      if scopes.len() <= 1 {
        return None;
      }
      for (slot, scope) in scopes.iter().enumerate() {
        by_runtime.extend(scope.runtime.iter().map(|&name| (name, slot)));
      }
    }
    Some(Self { scopes, by_runtime })
  }
}

/// Candidate indices double as vertex IDs. Only additional independent
/// copies need new vertices. Shared members follow their first-pass root.
pub(super) struct RuntimeScopes<'a> {
  pub shared: SharedGroups,
  pub partitions: Vec<Partition<'a>>,
  partition_by_module: FxHashMap<u32, usize>,
  chunks: &'a ChunkByUkey,
  module_count: usize,
  extra_modules: Vec<u32>,
}

impl<'a> RuntimeScopes<'a> {
  pub fn build(
    compilation: &'a Compilation,
    candidates: &Candidates,
    partition_candidates: &[u32],
    shared: SharedGroups,
  ) -> Self {
    let artifact = &compilation.build_chunk_graph_artifact;
    let mut result = Self {
      shared,
      partitions: Vec::new(),
      partition_by_module: FxHashMap::default(),
      chunks: &artifact.chunk_by_ukey,
      module_count: candidates.modules.len(),
      extra_modules: Vec::new(),
    };
    for &module in partition_candidates {
      if result.shared.root_of.contains_key(&module) {
        continue;
      }
      let id = candidates.modules[module as usize].identifier;
      let chunks = artifact.chunk_graph.get_module_chunks(id);
      if let Some(mut partition) = Partition::split(module, chunks, result.chunks) {
        for scope in partition.scopes.iter_mut().skip(1) {
          scope.vertex = result.vertex_count() as Vertex;
          result.extra_modules.push(module);
        }
        result
          .partition_by_module
          .insert(module, result.partitions.len());
        result.partitions.push(partition);
      }
    }
    result
  }

  pub fn partition(&self, module: u32) -> Option<&Partition<'a>> {
    self
      .partition_by_module
      .get(&module)
      .map(|&slot| &self.partitions[slot])
  }

  pub fn vertex_count(&self) -> usize {
    self.module_count + self.extra_modules.len()
  }

  pub fn module(&self, vertex: Vertex) -> u32 {
    if (vertex as usize) < self.module_count {
      vertex
    } else {
      self.extra_modules[vertex as usize - self.module_count]
    }
  }

  pub fn importer_vertex(
    &self,
    module: u32,
    target: &ChunkSet,
    original: &ChunkSet,
  ) -> Option<Vertex> {
    if same_chunks(target, original) {
      return Some(module);
    }
    if original.len() <= target.len() {
      return None;
    }
    let root = self.shared.root_of.get(&module).copied().unwrap_or(module);
    let partition = self.partition(root)?;
    // Any runtime of any target chunk identifies the only possible component.
    // Equal runtime names alone do not imply equal chunk placement.
    let name = self
      .chunks
      .expect_get(target.iter().next()?)
      .runtime()
      .iter()
      .next()?;
    let scope = &partition.scopes[*partition.by_runtime.get(name)?];
    same_chunks(target, &scope.chunks).then_some(scope.vertex)
  }
}
