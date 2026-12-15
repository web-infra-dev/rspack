use fixedbitset::FixedBitSet;
use rspack_collections::IdentifierMap;

use crate::{
  ArtifactExt, ExportsInfo, ExportsInfoData, ModuleIdentifier,
  incremental::{Incremental, IncrementalPasses},
  module_graph::rollback,
};

#[derive(Debug, Default)]
pub struct ExportsInfoArtifact {
  module_exports_info: IdentifierMap<ExportsInfo>,
  exports_info_map: rollback::DenseIdOverlayMap<ExportsInfo, ExportsInfoData>,
  has_inlined_exports: bool,
  inlined_exports_infos: FixedBitSet,
  inlined_backup: Option<(bool, FixedBitSet)>,
}

impl ArtifactExt for ExportsInfoArtifact {
  const PASS: IncrementalPasses = IncrementalPasses::BUILD_MODULE_GRAPH;

  fn recover(incremental: &Incremental, new: &mut Self, old: &mut Self) {
    if incremental.mutations_readable(Self::PASS) {
      std::mem::swap(new, old);
      new.reset();
    }
  }
}

impl ExportsInfoArtifact {
  #[allow(clippy::len_without_is_empty)]
  pub fn len(&self) -> usize {
    self.exports_info_map.len()
  }

  #[inline]
  pub fn has_inlined_exports(&self) -> bool {
    self.has_inlined_exports
  }

  #[inline]
  pub fn has_inlined_export_in(&self, id: ExportsInfo) -> bool {
    self.has_inlined_exports && self.inlined_exports_infos.contains(id.as_u32() as usize)
  }

  #[inline]
  pub fn mark_inlined_export(&mut self, id: ExportsInfo) {
    self.has_inlined_exports = true;
    let index = id.as_u32() as usize;
    if index >= self.inlined_exports_infos.len() {
      self.inlined_exports_infos.grow(index + 1);
    }
    self.inlined_exports_infos.insert(index);
  }

  pub fn new_exports_info(&mut self, module_identifier: ModuleIdentifier) {
    let info = ExportsInfoData::default();
    let id = info.id();
    self.set_exports_info_by_id(id, info);
    self.set_exports_info(module_identifier, id);
  }

  pub fn set_exports_info(
    &mut self,
    module_identifier: ModuleIdentifier,
    exports_info: ExportsInfo,
  ) {
    self
      .module_exports_info
      .insert(module_identifier, exports_info);
  }

  pub fn get_exports_info(&self, module_identifier: &ModuleIdentifier) -> ExportsInfo {
    *self
      .module_exports_info
      .get(module_identifier)
      .unwrap_or_else(|| panic!("{module_identifier} {self:#?}"))
  }

  pub fn get_exports_info_optional(
    &self,
    module_identifier: &ModuleIdentifier,
  ) -> Option<ExportsInfo> {
    self.module_exports_info.get(module_identifier).copied()
  }

  pub fn get_exports_info_data(&self, module_identifier: &ModuleIdentifier) -> &ExportsInfoData {
    self
      .exports_info_map
      .get(&self.get_exports_info(module_identifier))
      .expect("should have exports info")
  }

  pub fn get_exports_info_data_mut(
    &mut self,
    module_identifier: &ModuleIdentifier,
  ) -> &mut ExportsInfoData {
    let id = self.get_exports_info(module_identifier);
    self
      .exports_info_map
      .get_mut(&id)
      .expect("should have exports info")
  }

  pub fn set_exports_info_by_id(&mut self, id: ExportsInfo, info: ExportsInfoData) {
    self.exports_info_map.insert(id, info);
  }

  pub fn get_exports_info_by_id(&self, id: &ExportsInfo) -> &ExportsInfoData {
    self
      .exports_info_map
      .get(id)
      .expect("should have exports info")
  }

  pub fn get_exports_info_mut_by_id(&mut self, id: &ExportsInfo) -> &mut ExportsInfoData {
    self
      .exports_info_map
      .get_mut(id)
      .expect("should have exports info")
  }

  pub fn checkpoint(&mut self) {
    self.exports_info_map.checkpoint();
    self.inlined_backup = Some((self.has_inlined_exports, self.inlined_exports_infos.clone()));
  }

  pub(crate) fn has_checkpoint(&self) -> bool {
    self.exports_info_map.has_checkpoint()
  }

  pub fn reset(&mut self) {
    self.exports_info_map.reset();
    if let Some((has_inlined, inlined_set)) = self.inlined_backup.take() {
      self.has_inlined_exports = has_inlined;
      self.inlined_exports_infos = inlined_set;
    } else {
      self.has_inlined_exports = false;
      self.inlined_exports_infos.clear();
    }
  }

  pub fn reset_all_exports_info_used(&mut self) {
    self.exports_info_map.par_for_each_mut(|exports_info| {
      for export_info in exports_info.exports_mut().values_mut() {
        export_info.set_has_use_info();
      }
      exports_info.side_effects_only_info_mut().set_has_use_info();
      exports_info.other_exports_info_mut().set_has_use_info();
    });
  }
}

impl Extend<(ExportsInfo, ExportsInfoData)> for ExportsInfoArtifact {
  fn extend<T: IntoIterator<Item = (ExportsInfo, ExportsInfoData)>>(&mut self, iter: T) {
    for (id, info) in iter {
      self.set_exports_info_by_id(id, info);
    }
  }
}
