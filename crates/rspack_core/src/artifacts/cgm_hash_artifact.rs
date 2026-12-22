use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_hash::RspackHashDigest;

use crate::{
  ArtifactExt, ModuleIdentifier, RuntimeSpec, RuntimeSpecMap, incremental::IncrementalPasses,
};

#[derive(Debug, Default)]
pub struct CgmHashArtifact {
  module_to_hashes: IdentifierMap<RuntimeSpecMap<RspackHashDigest>>,
  circular_modules: IdentifierSet,
}

impl ArtifactExt for CgmHashArtifact {
  const PASS: IncrementalPasses = IncrementalPasses::MODULES_HASHES;
}

impl CgmHashArtifact {
  pub fn is_empty(&self) -> bool {
    self.module_to_hashes.is_empty()
  }

  pub fn get_runtime_map(
    &self,
    module: &ModuleIdentifier,
  ) -> Option<&RuntimeSpecMap<RspackHashDigest>> {
    self.module_to_hashes.get(module)
  }

  pub fn get(&self, module: &ModuleIdentifier, runtime: &RuntimeSpec) -> Option<&RspackHashDigest> {
    let hashes = self.module_to_hashes.get(module)?;
    hashes.get(runtime)
  }

  pub fn set_hashes(
    &mut self,
    module: ModuleIdentifier,
    hashes: RuntimeSpecMap<RspackHashDigest>,
  ) -> bool {
    if let Some(old) = self.module_to_hashes.get(&module)
      && old == &hashes
    {
      false
    } else {
      self.module_to_hashes.insert(module, hashes);
      true
    }
  }

  pub fn remove(&mut self, module: &ModuleIdentifier) -> Option<RuntimeSpecMap<RspackHashDigest>> {
    self.module_to_hashes.remove(module)
  }

  pub fn circular_modules(&self) -> &IdentifierSet {
    &self.circular_modules
  }

  pub fn set_circular_modules(&mut self, modules: IdentifierSet) {
    self.circular_modules = modules;
  }

  pub fn clear(&mut self) {
    self.module_to_hashes.clear();
    self.circular_modules.clear();
  }
}
