use rspack_intern::Atom;
use rustc_hash::FxHashSet;

use crate::{
  Compilation, ConcatenatedModule, ExportProvided, ExportsInfoArtifact, ModuleGraph,
  ModuleIdentifier,
};

pub fn is_constant_export(
  module: &ModuleIdentifier,
  name: &Atom,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  let mut seen = FxHashSet::default();
  let mut current = mg.module_by_identifier(module).map(|module| (module, name));
  while let Some((module, name)) = current {
    if !module.build_meta().esm() {
      return false;
    }
    let Some(info) = exports_info_artifact
      .get_exports_info_data(&module.identifier())
      .named_exports(name)
    else {
      return false;
    };
    if !matches!(info.provided(), Some(ExportProvided::Provided)) {
      return false;
    }
    if info.terminal_binding() {
      return info.constant();
    }
    if info.target().len() != 1 || !seen.insert(info.id()) {
      return false;
    }
    current = info.target().values().next().and_then(|target| {
      let [name] = target.export.as_deref()? else {
        return None;
      };
      let module = mg.get_module_by_dependency_id(&target.dependency?)?;
      Some((module, name))
    });
  }
  false
}

const MIN_CAPTURE_WEIGHT: usize = 20;

#[derive(Debug, Default, Clone, Copy)]
pub struct ImportUsage {
  weight: usize,
}

impl ImportUsage {
  pub fn add(&mut self, needs_receiver_guard: bool) {
    self.weight += if needs_receiver_guard { 5 } else { 1 };
  }

  pub fn is_worth_capturing(&self) -> bool {
    self.weight >= MIN_CAPTURE_WEIGHT
  }
}

impl Compilation {
  pub fn is_acyclic_module(&self, module: &ModuleIdentifier) -> bool {
    let module = self
      .get_module_graph()
      .module_by_identifier(module)
      .and_then(|module| module.downcast_ref::<ConcatenatedModule>())
      .map_or(*module, |module| module.get_root());
    matches!(
      self.circular_modules.is_circular_module(&module),
      Some(false)
    )
  }
}
