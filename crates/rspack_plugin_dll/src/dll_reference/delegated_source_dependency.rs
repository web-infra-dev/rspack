use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AffectType, AsContextDependency, AsDependencyCodeGeneration, Dependency, DependencyCategory,
  DependencyId, DependencyType, ModuleDependency, Request,
};

#[cacheable]
#[derive(Debug)]
pub struct DelegatedSourceDependency {
  id: DependencyId,
  request: Request,
}

impl DelegatedSourceDependency {
  pub fn new(request: String) -> Self {
    Self {
      id: DependencyId::new(),
      request: request.into(),
    }
  }
}

#[cacheable_dyn]
impl Dependency for DelegatedSourceDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn could_affect_referencing_module(&self) -> AffectType {
    AffectType::True
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::DelegatedSource
  }
}

#[cacheable_dyn]
impl ModuleDependency for DelegatedSourceDependency {
  fn request(&self) -> &Request {
    &self.request
  }
}

impl AsContextDependency for DelegatedSourceDependency {}

impl AsDependencyCodeGeneration for DelegatedSourceDependency {}
