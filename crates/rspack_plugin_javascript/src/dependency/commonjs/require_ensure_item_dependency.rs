use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AffectType, AsContextDependency, AsDependencyCodeGeneration, Dependency, DependencyCategory,
  DependencyId, DependencyRange, DependencyType, ModuleDependency, Request,
};
use rspack_intern::Atom;

#[cacheable]
#[derive(Debug)]
pub struct RequireEnsureItemDependency {
  id: DependencyId,
  request: Request,
  range: DependencyRange,
}

impl RequireEnsureItemDependency {
  pub fn new(request: Atom, range: DependencyRange) -> Self {
    Self {
      id: DependencyId::new(),
      request: request.into(),
      range,
    }
  }
}

#[cacheable_dyn]
impl Dependency for RequireEnsureItemDependency {
  fn id(&self) -> &rspack_core::DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::CommonJS
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::RequireEnsureItem
  }

  fn range(&self) -> Option<DependencyRange> {
    Some(self.range)
  }

  fn could_affect_referencing_module(&self) -> AffectType {
    AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for RequireEnsureItemDependency {
  fn request(&self) -> &Request {
    &self.request
  }
}

impl AsDependencyCodeGeneration for RequireEnsureItemDependency {}

impl AsContextDependency for RequireEnsureItemDependency {}
