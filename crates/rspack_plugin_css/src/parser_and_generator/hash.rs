use rspack_collections::IdentifierSet;
use rspack_core::{ChunkGraph, Compilation, CssExportType, Module, ModuleIdentifier};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};

use crate::{
  dependency::CssImportDependency,
  parser_and_generator::walker::{CssModuleGraphSink, CssModuleGraphWalker},
  utils::css_module_export_type,
};

pub(crate) fn hash_css_modules(
  module: &dyn Module,
  compilation: &Compilation,
  exports_only: bool,
  hasher: &mut RspackHasher,
) {
  let mut sink = CssHashSink {
    compilation,
    exports_only,
    root: module.identifier(),
    hasher,
    visited: IdentifierSet::default(),
    hashed_ids: IdentifierSet::default(),
  };
  sink.visit_module(module);
  CssModuleGraphWalker::new(compilation)
    .walk_css_imports(&mut sink, module, true)
    .expect("CSS hash sink should not fail");
}

struct CssHashSink<'a> {
  compilation: &'a Compilation,
  exports_only: bool,
  root: ModuleIdentifier,
  hasher: &'a mut RspackHasher,
  visited: IdentifierSet,
  hashed_ids: IdentifierSet,
}

impl CssHashSink<'_> {
  fn hash_module_id(&mut self, identifier: ModuleIdentifier) {
    if identifier != self.root && self.hashed_ids.insert(identifier) {
      ChunkGraph::get_module_id(&self.compilation.module_ids_artifact, identifier)
        .hash(self.hasher);
    }
  }
}

impl<'g> CssModuleGraphSink<'g> for CssHashSink<'_> {
  type ExportValue = ();
  type State = ();

  fn visit_module(&mut self, module: &dyn Module) -> bool {
    let identifier = module.identifier();
    if !self.visited.insert(identifier) {
      return false;
    }
    module.build_info().hash.hash(self.hasher);
    if module.build_meta().need_id_in_concatenation()
      || (!self.exports_only && css_module_export_type(module) == Some(CssExportType::Style))
    {
      self.hash_module_id(identifier);
    }
    true
  }

  fn enter_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<Option<Self::State>> {
    Ok(self.visit_module(module).then_some(()))
  }
}
