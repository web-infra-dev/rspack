use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsDependencyCodeGeneration, Dependency, DependencyCategory, DependencyId,
  DependencyType, ModuleDependency, ModuleLayer, ResourceIdentifier,
};

use crate::push_identifier_component;

fn exposed_resource_identifier(exposed_name: &str, request: &str, layer: Option<&str>) -> String {
  let mut resource_identifier = String::from("exposed dependency ");
  push_identifier_component(&mut resource_identifier, exposed_name);
  push_identifier_component(&mut resource_identifier, request);
  if let Some(layer) = layer {
    resource_identifier.push('1');
    push_identifier_component(&mut resource_identifier, layer);
  } else {
    resource_identifier.push('0');
  }
  resource_identifier
}

#[cacheable]
#[derive(Debug)]
pub struct ContainerExposedDependency {
  id: DependencyId,
  request: rspack_core::Request,
  pub exposed_name: String,
  layer: Option<Box<ModuleLayer>>,
  resource_identifier: ResourceIdentifier,
  dependency_type: DependencyType,
}

impl ContainerExposedDependency {
  pub fn new(exposed_name: String, request: String, layer: Option<ModuleLayer>) -> Self {
    let resource_identifier =
      exposed_resource_identifier(&exposed_name, &request, layer.as_deref()).into();
    Self {
      id: DependencyId::new(),
      request: request.into(),
      exposed_name,
      layer: layer.map(Box::new),
      resource_identifier,
      dependency_type: DependencyType::ContainerExposed,
    }
  }

  pub fn new_shared_fallback(request: String) -> Self {
    let resource_identifier = format!("share-container-fallback:{request}").into();
    Self {
      id: DependencyId::new(),
      request: request.into(),
      exposed_name: String::new(),
      layer: None,
      resource_identifier,
      dependency_type: DependencyType::ShareContainerFallback,
    }
  }
}

#[cacheable_dyn]
impl Dependency for ContainerExposedDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &self.dependency_type
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    self.layer.as_deref()
  }

  fn resource_identifier(&self) -> Option<std::borrow::Cow<'_, str>> {
    Some(std::borrow::Cow::Borrowed(
      self.resource_identifier.as_str(),
    ))
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for ContainerExposedDependency {
  fn request(&self) -> &rspack_core::Request {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.request
  }
}

impl AsContextDependency for ContainerExposedDependency {}
impl AsDependencyCodeGeneration for ContainerExposedDependency {}
