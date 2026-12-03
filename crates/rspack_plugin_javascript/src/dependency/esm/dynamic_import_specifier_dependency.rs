use std::hash::Hash;

use rspack_cacheable::{cacheable, cacheable_dyn, with::AsPreset};
use rspack_core::{
  AffectType, AsContextDependency, AsModuleDependency, Compilation, Dependency, DependencyCategory,
  DependencyCodeGeneration, DependencyId, DependencyRange, DependencyTemplate,
  DependencyTemplateType, DependencyType, ModuleIdentifier, RuntimeSpec, TemplateContext,
  TemplateReplaceSource, UsedNameItem,
};
use rspack_hash::RspackHasher;

use crate::Atom;

#[cacheable]
#[derive(Debug)]
pub struct DynamicImportSpecifierDependency {
  id: DependencyId,
  import_id: Option<DependencyId>,
  range: DependencyRange,
  #[cacheable(with=AsPreset)]
  name: Atom,
}

impl DynamicImportSpecifierDependency {
  pub(crate) fn new(range: DependencyRange, name: Atom) -> Self {
    Self {
      id: DependencyId::new(),
      import_id: None,
      range,
      name,
    }
  }

  pub(crate) fn with_import_id(mut self, import_id: DependencyId) -> Self {
    self.import_id = Some(import_id);
    self
  }

  pub fn import_id(&self) -> Option<&DependencyId> {
    self.import_id.as_ref()
  }

  pub fn replacement(
    &self,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) -> Option<(ModuleIdentifier, DependencyRange, Atom)> {
    let target = compilation
      .get_module_graph()
      .get_module_by_dependency_id(self.import_id()?)?
      .identifier();
    let export = compilation
      .exports_info_artifact
      .get_exports_info_data(&target)
      .get_read_only_export_info(&self.name);
    match export.get_used_name(Some(&self.name), runtime) {
      Some(UsedNameItem::Str(used)) if used != self.name => Some((target, self.range, used)),
      _ => None,
    }
  }
}

#[cacheable_dyn]
impl Dependency for DynamicImportSpecifierDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::DynamicImportSpecifier
  }

  fn could_affect_referencing_module(&self) -> AffectType {
    AffectType::False
  }
}

impl AsContextDependency for DynamicImportSpecifierDependency {}
impl AsModuleDependency for DynamicImportSpecifierDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for DynamicImportSpecifierDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &Compilation,
    runtime: Option<&RuntimeSpec>,
  ) {
    if let Some((_, range, name)) = self.replacement(compilation, runtime) {
      range.hash(hasher);
      name.hash(hasher);
    }
  }

  fn dependency_template(&self) -> Option<DependencyTemplateType> {
    Some(DynamicImportSpecifierDependencyTemplate::template_type())
  }
}

#[derive(Debug)]
pub struct DynamicImportSpecifierDependencyTemplate;

impl DynamicImportSpecifierDependencyTemplate {
  pub fn template_type() -> DependencyTemplateType {
    DependencyTemplateType::Dependency(DependencyType::DynamicImportSpecifier)
  }
}

impl DependencyTemplate for DynamicImportSpecifierDependencyTemplate {
  fn render(
    &self,
    dep: &dyn DependencyCodeGeneration,
    source: &mut TemplateReplaceSource,
    context: &mut TemplateContext,
  ) {
    let dep = dep
      .as_any()
      .downcast_ref::<DynamicImportSpecifierDependency>()
      .expect("DynamicImportSpecifierDependency expected");
    if let Some((_, range, name)) = dep.replacement(context.compilation, context.runtime) {
      source.replace(range.start, range.end, name.to_string(), None);
    }
  }
}
