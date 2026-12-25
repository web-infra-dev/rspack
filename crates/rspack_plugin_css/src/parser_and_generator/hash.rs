use rspack_collections::IdentifierSet;
use rspack_core::{ChunkGraph, Compilation, CssExportType, Module, ModuleIdentifier, RuntimeSpec};
use rspack_error::Result;
use rspack_hash::{RspackHash, RspackHasher};
use rspack_intern::Atom;

use crate::{
  css_exports::{css_export_name, find_export},
  dependency::{CssIcssImportDependency, CssImportDependency},
  parser_and_generator::walker::{
    CssExportRequirements, CssImportVisit, CssModuleGraphSink, CssModuleGraphWalker,
    get_copies_on_paths,
  },
  utils::css_module_export_type,
};

pub(crate) fn hash_css_modules(
  module: &dyn Module,
  compilation: &Compilation,
  runtime: Option<&RuntimeSpec>,
  exports_only: bool,
  hasher: &mut RspackHasher,
) {
  let is_style = css_module_export_type(module) == Some(CssExportType::Style);
  let mut sink = CssHashSink {
    root_module: module,
    compilation,
    runtime,
    exports_only,
    is_style,
    root: module.identifier(),
    hasher,
    visited: IdentifierSet::default(),
    hashed_ids: IdentifierSet::default(),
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
  runtime: Option<&'a RuntimeSpec>,
  exports_only: bool,
  is_style: bool,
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
      || css_module_export_type(module) == Some(CssExportType::Style)
    {
      self.hash_module_id(identifier);
    }
    true
  }

  fn visit_icss_import(
    &mut self,
    _walker: &mut CssModuleGraphWalker<'g>,
    import: &'g CssIcssImportDependency,
    module: &'g dyn Module,
    _requirements: CssExportRequirements,
    _follow_self_imports: bool,
  ) -> Result<Self::ExportValue> {
    let identifier = module.identifier();
    if identifier != self.root
      && (find_export(module, import.import_name()).is_none()
        || (self.exports_only && css_module_export_type(module) == Some(CssExportType::Style)))
    {
      self.hash_module_id(identifier);
      let export_name = css_export_name(module, import.import_name());
      if let Some(exports_info) = self
        .compilation
        .exports_info_artifact
        .get_exports_info_optional(&identifier)
      {
        exports_info
          .as_data(&self.compilation.exports_info_artifact)
          .get_read_only_export_info(&Atom::from(export_name.as_str()))
          .get_used_name(None, self.runtime)
          .hash(self.hasher);
      }
    }
    Ok(())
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
