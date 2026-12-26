use futures::Future;
use rspack_collections::Identifier;
use rspack_error::Result;
use rspack_util::concat_string;

use crate::{
  ArtifactExt, CacheOptions, ChunkGraph, Compilation, CompilerOptions, MemoryCacheGenerations,
  MemoryGCStorage, ModuleIdentifier, RuntimeGlobals, RuntimeSpec,
  incremental::{Incremental, IncrementalPasses},
};

#[derive(Debug, Default)]
pub struct ProcessRuntimeRequirementsCacheArtifact {
  storage: Option<MemoryGCStorage<RuntimeGlobals>>,
}

impl ArtifactExt for ProcessRuntimeRequirementsCacheArtifact {
  const PASS: IncrementalPasses = IncrementalPasses::MODULES_RUNTIME_REQUIREMENTS;

  fn recover(_incremental: &Incremental, new: &mut Self, old: &mut Self) {
    *new = std::mem::take(old);
    new.start_next_generation();
  }
}

impl ProcessRuntimeRequirementsCacheArtifact {
  pub fn new(options: &CompilerOptions) -> Self {
    let max_generations = match &options.cache {
      CacheOptions::Disabled => return Self::default(),
      CacheOptions::Persistent(_) => 1,
      CacheOptions::Memory { max_generations } => match max_generations {
        MemoryCacheGenerations::Finite(limit) => limit.get(),
        MemoryCacheGenerations::Unlimited => u32::MAX,
      },
    };
    Self {
      storage: Some(MemoryGCStorage::new(max_generations)),
    }
  }

  pub fn start_next_generation(&self) {
    if let Some(storage) = &self.storage {
      storage.start_next_generation();
    }
  }

  pub async fn use_cache<G, F>(
    &self,
    module: ModuleIdentifier,
    runtime: &RuntimeSpec,
    compilation: &Compilation,
    generator: G,
  ) -> Result<RuntimeGlobals>
  where
    G: FnOnce() -> F,
    F: Future<Output = Result<RuntimeGlobals>>,
  {
    let Some(storage) = &self.storage else {
      return generator().await;
    };

    let hash = ChunkGraph::get_module_hash(compilation, module, runtime)
      .expect("should have cgm hash in process_runtime_requirements");
    let cache_key = Identifier::from(concat_string!(
      module.as_str(),
      "|",
      hash.encoded(),
      "|",
      runtime.identity_key(&compilation.runtime_names)
    ));

    if let Some(value) = storage.get(&cache_key) {
      Ok(value)
    } else {
      let res = generator().await?;
      storage.set(cache_key, res);
      Ok(res)
    }
  }
}
