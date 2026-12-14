use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsDependencyCodeGeneration, Dependency, DependencyCategory, DependencyId,
  DependencyType, ModuleDependency,
};

#[cacheable]
#[derive(Debug)]
pub struct FallbackDependency {
  id: DependencyId,
  resource_identifier: rspack_core::Request,
  pub requests: Vec<String>,
}

impl FallbackDependency {
  pub fn new(requests: Vec<String>) -> Self {
    let resource_identifier =
      rspack_core::Request::raw(&format!("fallback {}", requests.join(" ")));
    Self {
      id: DependencyId::new(),
      resource_identifier,
      requests,
    }
  }
}

#[cacheable_dyn]
impl Dependency for FallbackDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &DependencyType::RemoteToFallback
  }

  fn resource_identifier(&self) -> Option<std::borrow::Cow<'_, str>> {
    Some(std::borrow::Cow::Borrowed(
      self.resource_identifier.as_str(),
    ))
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::Transitive
  }
}

#[cacheable_dyn]
impl ModuleDependency for FallbackDependency {
  fn request(&self) -> &rspack_core::Request {
    &self.resource_identifier
  }
}

impl AsContextDependency for FallbackDependency {}
impl AsDependencyCodeGeneration for FallbackDependency {}
