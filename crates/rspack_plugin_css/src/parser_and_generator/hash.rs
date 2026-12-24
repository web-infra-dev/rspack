use rspack_collections::IdentifierSet;
use rspack_core::{ChunkGraph, Compilation, CssExportType, Module};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};

use crate::{
  dependency::CssImportDependency,
  parser_and_generator::walker::{
    CssImportVisit, CssModuleGraphSink, CssModuleGraphWalker, get_copies_on_paths,
  },
  utils::css_module_export_type,
};

pub(crate) fn hash_css_modules(
  module: &dyn Module,
  compilation: &Compilation,
  hasher: &mut RspackHasher,
) {
  let is_style = css_module_export_type(module) == Some(CssExportType::Style);
  let mut sink = CssHashSink {
    root_module: module,
    compilation,
    is_style,
    hasher,
    visited: IdentifierSet::default(),
  };
  sink.visit_module(module);
  CssModuleGraphWalker::new(compilation)
    .with_import_cycles(module)
    .walk_css_imports(&mut sink, module, true)
    .expect("CSS hash sink should not fail");
}

struct CssHashSink<'a> {
  root_module: &'a dyn Module,
  compilation: &'a Compilation,
  is_style: bool,
  hasher: &'a mut RspackHasher,
  visited: IdentifierSet,
}

impl<'g> CssModuleGraphSink<'g> for CssHashSink<'_> {
  type ExportValue = ();
  type State = ();

  fn visit_module(&mut self, module: &dyn Module) -> bool {
    if !self.visited.insert(module.identifier()) {
      return false;
    }
    module.build_info().hash.hash(self.hasher);
    true
  }

  fn enter_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    _dependency: &'g CssImportDependency,
    module: &'g dyn Module,
    _include_import_sources: bool,
  ) -> Result<CssImportVisit<Self::State>> {
    if !self.visit_module(module) {
      return Ok(CssImportVisit::Skip);
    }
    if self.is_style {
      for ancestor in get_copies_on_paths(
        self.root_module,
        module,
        self.compilation.get_module_graph(),
      ) {
        if let Some(id) = ChunkGraph::get_module_id(&self.compilation.module_ids_artifact, ancestor)
        {
          "copy".hash(self.hasher);
          id.hash(self.hasher);
        }
      }
    }
    Ok(CssImportVisit::Enter(()))
  }
}
