use std::sync::{Arc, OnceLock};

use rspack_collections::{IdentifierMap, SsoHashSet};
use rspack_core::{
  ChunkUkey, Context, ModuleIdentifier, ModuleRef, OptimizationBailoutItem, RuntimeCondition,
};

use super::{
  CachedIncomingModule, ConcatenationSearchContext, ModuleConcatenationPlugin,
  RuntimeIdentifierCache, is_connection_active_in_runtime,
};

// Search failures propagate through importers and are often discarded when a
// group succeeds. Clone only IDs and shared search results along those paths.
#[derive(Debug, Clone)]
pub(super) enum ConcatenationProblem {
  Ineligible(ModuleIdentifier),
  MissingChunks(ModuleIdentifier),
  ReferencedFromNonModule(ModuleIdentifier),
  RuntimeDependent {
    module: ModuleIdentifier,
    modules: Arc<[(ModuleIdentifier, RuntimeCondition)]>,
  },
  ReferencedFromDifferentChunks {
    module: ModuleIdentifier,
    incoming: Arc<[CachedIncomingModule]>,
  },
  UnsupportedSyntax {
    module: ModuleIdentifier,
    incoming: Arc<[CachedIncomingModule]>,
  },
}

struct BailoutModule {
  module: ModuleRef,
  context: Context,
  name: OnceLock<String>,
}

impl BailoutModule {
  fn name(&self) -> &str {
    self
      .name
      .get_or_init(|| self.module.readable_identifier(&self.context).into_owned())
  }
}

type NamedChunks = Arc<[(ChunkUkey, Option<Box<str>>)]>;

struct ChunkImporter {
  module: Arc<BailoutModule>,
  chunks: Arc<SsoHashSet<ChunkUkey>>,
}

// Keep only inputs referenced by surviving warnings. Module references are
// immutable after make, but chunk membership and names can change during seal.
#[derive(Default)]
pub(super) struct BailoutSnapshots {
  modules: IdentifierMap<Arc<BailoutModule>>,
  named_chunks: IdentifierMap<NamedChunks>,
  importers: RuntimeIdentifierCache<Arc<[ChunkImporter]>>,
}

impl BailoutSnapshots {
  fn module(
    &mut self,
    context: &ConcatenationSearchContext,
    id: ModuleIdentifier,
  ) -> Arc<BailoutModule> {
    Arc::clone(self.modules.entry(id).or_insert_with(|| {
      let compilation = context.compilation;
      Arc::new(BailoutModule {
        module: compilation
          .get_module_graph()
          .module_by_identifier(&id)
          .expect("should have module")
          .clone(),
        context: compilation.options.context.clone(),
        name: OnceLock::new(),
      })
    }))
  }

  fn named_chunks(
    &mut self,
    context: &ConcatenationSearchContext,
    id: ModuleIdentifier,
  ) -> NamedChunks {
    Arc::clone(self.named_chunks.entry(id).or_insert_with(|| {
      let chunks = &context.module_cache[&id].chunks;
      let chunk_by_ukey = &context.compilation.build_chunk_graph_artifact.chunk_by_ukey;
      chunks
        .iter()
        .map(|key| (*key, chunk_by_ukey.expect_get(key).name().map(Into::into)))
        .collect()
    }))
  }

  // Active importers are shared across roots in a runtime. Each root compares
  // its own chunks against their original membership when the message is read.
  fn chunk_importers(
    &mut self,
    context: &ConcatenationSearchContext,
    module: ModuleIdentifier,
    incoming: &[CachedIncomingModule],
  ) -> Arc<[ChunkImporter]> {
    if let Some(importers) = self.importers.get(&module, Some(context.runtime)) {
      return Arc::clone(importers);
    }
    let chunk_graph = &context.compilation.build_chunk_graph_artifact.chunk_graph;
    let importers = incoming
      .iter()
      .map(|origin| {
        let id = origin.module_identifier;
        let chunks = context.module_cache.get(&id).map_or_else(
          || Arc::new(chunk_graph.get_module_chunks(id).clone()),
          |cached| Arc::clone(&cached.chunks),
        );
        ChunkImporter {
          module: self.module(context, id),
          chunks,
        }
      })
      .collect::<Arc<[_]>>();
    self
      .importers
      .insert(module, Some(context.runtime), Arc::clone(&importers));
    importers
  }

  pub(super) fn capture(
    &mut self,
    plugin: &ModuleConcatenationPlugin,
    context: &ConcatenationSearchContext,
    root: ModuleIdentifier,
    candidate: ModuleIdentifier,
    problem: ConcatenationProblem,
  ) -> OptimizationBailoutItem {
    match problem {
      ConcatenationProblem::Ineligible(id) => {
        let reason = plugin.get_inner_bailout_reason(&id);
        OptimizationBailoutItem::deferred(move || {
          let mut message = format!("ModuleConcatenation bailout: Cannot concat with {candidate}");
          if id != candidate {
            message.push_str(&format!(" because of {id}"));
          }
          if let Some(reason) = reason {
            message.push_str(": ");
            message.push_str(&reason);
          }
          message
        })
      }
      ConcatenationProblem::MissingChunks(module) => {
        let expected = self.named_chunks(context, root);
        let actual = self.named_chunks(context, module);
        let actual_keys = Arc::clone(&context.module_cache[&module].chunks);
        let module = self.module(context, module);
        deferred_problem(candidate, move || {
          let mut missing = expected
            .iter()
            .filter(|(key, _)| !actual_keys.contains(key))
            .map(|(_, name)| name.as_deref().unwrap_or("unnamed chunk(s)"))
            .collect::<Vec<_>>();
          missing.sort_unstable();
          let mut names = actual
            .iter()
            .map(|(_, name)| name.as_deref().unwrap_or("unnamed chunk(s)"))
            .collect::<Vec<_>>();
          names.sort_unstable();
          format!(
            "Module {} is not in the same chunk(s) (expected in chunk(s) {}, module is in chunk(s) {})",
            module.name(),
            missing.join(", "),
            names.join(", ")
          )
        })
      }
      ConcatenationProblem::ReferencedFromNonModule(module) => {
        let module = self.module(context, module);
        deferred_problem(candidate, move || {
          format!("Module {} is referenced", module.name())
        })
      }
      ConcatenationProblem::RuntimeDependent { module, modules } => {
        let module = self.module(context, module);
        let expected_runtime = context.runtime.clone();
        let origins = modules
          .iter()
          .map(|(id, _)| self.module(context, *id))
          .collect::<Vec<_>>();
        deferred_problem(candidate, move || {
          let names = origins
            .iter()
            .zip(modules.iter())
            .map(|(origin, (_, condition))| {
              format!(
                "{} (expected runtime {}, module is only referenced in {})",
                origin.name(),
                expected_runtime,
                condition.as_spec().expect("should be spec")
              )
            })
            .collect::<Vec<_>>();
          format!(
            "Module {} is runtime-dependent referenced by these modules: {}",
            module.name(),
            names.join(", ")
          )
        })
      }
      ConcatenationProblem::ReferencedFromDifferentChunks { module, incoming } => {
        let origins = self.chunk_importers(context, module, &incoming);
        let root_chunks = Arc::clone(&context.module_cache[&root].chunks);
        let module = self.module(context, module);
        deferred_problem(candidate, move || {
          let mut names = origins
            .iter()
            .filter(|origin| !root_chunks.is_subset(&origin.chunks))
            .map(|origin| origin.module.name())
            .collect::<Vec<_>>();
          names.sort_unstable();
          format!(
            "Module {} is referenced from different chunks by these modules: {}",
            module.name(),
            names.join(", ")
          )
        })
      }
      ConcatenationProblem::UnsupportedSyntax { module, incoming } => {
        let cached = &context.module_cache[&module];
        let graph = context.compilation.get_module_graph();
        let artifacts = context.module_graph_artifacts();
        let origins = incoming
          .iter()
          .filter(|origin| origin.has_non_esm_connection)
          .map(|origin| {
            let id = origin.module_identifier;
            let types = cached.incomings.from_modules[&id]
              .iter()
              .filter(|connection| {
                !connection.is_esm
                  && is_connection_active_in_runtime(
                    connection,
                    Some(context.runtime),
                    &cached.runtime,
                    graph,
                    &artifacts,
                  )
              })
              .map(|item| {
                graph
                  .dependency_by_id(&item.connection.dependency_id)
                  .dependency_type()
                  .as_str()
              })
              .collect::<Vec<_>>();
            (self.module(context, id), types)
          })
          .collect::<Vec<_>>();
        let module = self.module(context, module);
        deferred_problem(candidate, move || {
          let names = origins
            .into_iter()
            .map(|(origin, mut types)| {
              types.sort_unstable();
              format!("{} (referenced with {})", origin.name(), types.join(","))
            })
            .collect::<Vec<_>>();
          format!(
            "Module {} is referenced from these modules with unsupported syntax: {}",
            module.name(),
            names.join(", ")
          )
        })
      }
    }
  }
}

fn deferred_problem(
  candidate: ModuleIdentifier,
  explain: impl FnOnce() -> String + Send + Sync + 'static,
) -> OptimizationBailoutItem {
  OptimizationBailoutItem::deferred(move || {
    format!(
      "ModuleConcatenation bailout: Cannot concat with {candidate}: {}",
      explain()
    )
  })
}
