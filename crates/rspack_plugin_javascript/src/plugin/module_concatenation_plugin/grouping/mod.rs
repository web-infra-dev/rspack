//! Plan groups in two passes. For A → C → D and B → C → D, first prove
//! that D always follows C. Then decide whether each independent copy of C
//! can join A or B. Copies sharing a runtime must agree on a single owner.

mod boundaries;
mod importers;
mod ownership;
mod scopes;

use std::borrow::Cow;

use rayon::prelude::*;
use rspack_collections::SsoHashSet;
use rspack_core::{
  ChunkUkey, Compilation, CompilationLogger, Logger, ModuleIdentifier, RuntimeCondition,
  RuntimeSpec, filter_runtime,
};
use rspack_util::sort::SortExt;
use smallvec::SmallVec;

use self::{
  boundaries::Groups,
  importers::{ImporterAnalysis, SharedGroups},
  scopes::RuntimeScopes,
};
use super::{ConcatConfiguration, candidates::Candidates, module_runtime};

type Vertex = u32;
type VertexList = SmallVec<[Vertex; 2]>;
type ChunkSet = SsoHashSet<ChunkUkey>;

fn same_chunks(left: &ChunkSet, right: &ChunkSet) -> bool {
  left.len() == right.len() && left.is_subset(right)
}

pub(super) fn plan(
  compilation: &Compilation,
  candidates: &Candidates,
  logger: &CompilationLogger,
) -> Vec<ConcatConfiguration> {
  let analysis = ImporterAnalysis {
    compilation,
    candidates,
  };

  let start = logger.time("build shared groups");
  let shared = analysis.shared_groups();
  logger.time_end(start);

  let start = logger.time("build runtime scopes");
  let scopes = RuntimeScopes::build(compilation, candidates, shared);
  logger.time_end(start);

  let start = logger.time("collect importers");
  let importers = analysis.scoped_importers(&scopes);
  logger.time_end(start);

  let start = logger.time("resolve groups");
  let groups = Groups::resolve(compilation, candidates, &scopes, &importers);
  logger.time_end(start);
  drop(importers);

  let start = logger.time("materialize groups");
  let configurations = materialize(compilation, candidates, &scopes, groups);
  logger.time_end(start);
  configurations
}

fn materialize(
  compilation: &Compilation,
  candidates: &Candidates,
  scopes: &RuntimeScopes,
  groups: Groups,
) -> Vec<ConcatConfiguration> {
  let Groups {
    owners,
    mut members,
  } = groups;
  // A group made entirely of first-pass dependencies still needs one
  // replacement when its root is public in at least one runtime.
  for &root in scopes.shared.members.keys() {
    let partition = scopes
      .partition(root)
      .expect("shared root has independent copies");
    if let Some(scope) = partition.public_scopes(&owners).next() {
      members.entry(scope.vertex).or_default();
    }
  }

  let mut result: Vec<_> = members
    .into_par_iter()
    .filter_map(|(vertex, members)| {
      let root = scopes.module(vertex);
      let root_id = candidates.modules[root as usize].identifier;
      let mut replacement_chunks = None;
      if let Some(partition) = scopes.partition(root) {
        // All public copies now have identical membership. Emit only the first.
        let public = || partition.public_scopes(&owners);
        if public().next()?.vertex != vertex {
          return None;
        }
        if public().count() != partition.scopes.len() {
          let mut chunks = ChunkSet::default();
          for scope in public() {
            chunks.extend(scope.chunks.iter().copied());
          }
          replacement_chunks = Some(Box::new(chunks));
        }
      }

      let mut inner = SmallVec::<[_; 3]>::with_capacity(members.len());
      for module in std::iter::once(root).chain(members.iter().map(|&member| scopes.module(member)))
      {
        if module != root {
          inner.push(candidates.modules[module as usize].identifier);
        }
        if let Some(shared) = scopes.shared.members.get(&module) {
          inner.extend(
            shared
              .iter()
              .map(|&index| candidates.modules[index as usize].identifier),
          );
        }
      }
      inner.sort_introsort();

      let active = active_runtime(compilation, root_id, replacement_chunks.as_deref());
      let mut group = ConcatConfiguration::with_capacity(root_id, active, inner.len() + 1);
      group.modules.extend(inner);
      group.replacement_chunks = replacement_chunks;
      Some(group)
    })
    .collect();
  result.sort_introsort_by_key(|group| group.root_module);
  result
}

fn active_runtime(
  compilation: &Compilation,
  root_id: ModuleIdentifier,
  chunks: Option<&ChunkSet>,
) -> Option<RuntimeSpec> {
  let runtime = match chunks {
    None => module_runtime(compilation, root_id),
    Some(chunks) => Cow::Owned(RuntimeSpec::from_runtimes(chunks.iter().map(|key| {
      compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(key)
        .runtime()
    }))),
  };
  let exports = compilation
    .exports_info_artifact
    .get_exports_info_data(&root_id);
  match filter_runtime(Some(&runtime), |r| exports.is_module_used(r)) {
    RuntimeCondition::Boolean(true) => Some(runtime.into_owned()),
    RuntimeCondition::Boolean(false) => None,
    RuntimeCondition::Spec(spec) => Some(spec),
  }
}
