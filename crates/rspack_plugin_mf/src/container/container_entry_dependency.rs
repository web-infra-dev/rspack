use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsDependencyCodeGeneration, Dependency, DependencyCategory, DependencyId,
  DependencyType, ModuleDependency,
};

use crate::{EnhancedExposeOptions, ShareScope, SharedIdentity};

#[cacheable]
#[derive(Debug)]
pub struct ContainerEntryDependency {
  id: DependencyId,
  pub name: String,
  pub exposes: Vec<(String, EnhancedExposeOptions)>,
  pub share_scope: ShareScope,
  pub request: Option<rspack_core::Request>,
  pub version: Option<String>,
  pub(crate) share_key: Option<String>,
  pub(crate) layer: Option<String>,
  resource_identifier: rspack_core::Request,
  pub(crate) enhanced: bool,
  dependency_type: DependencyType,
}

impl ContainerEntryDependency {
  pub fn new(
    name: String,
    exposes: Vec<(String, EnhancedExposeOptions)>,
    share_scope: ShareScope,
    enhanced: bool,
  ) -> Self {
    let resource_identifier = rspack_core::Request::raw(&format!("container-entry-{name}"));
    Self {
      id: DependencyId::new(),
      name,
      exposes,
      share_scope,
      request: None,
      version: None,
      share_key: None,
      layer: None,
      resource_identifier,
      enhanced,
      dependency_type: DependencyType::ContainerEntry,
    }
  }

  pub(crate) fn new_share_container_entry(
    name: String,
    request: String,
    version: String,
    share_scope: ShareScope,
    share_key: String,
    layer: Option<String>,
  ) -> Self {
    let shared_identity = SharedIdentity::new(&share_scope, &share_key, layer.as_deref());
    let identity_key = shared_identity.identifier_key();
    let resource_identifier =
      rspack_core::Request::raw(&format!("share-container-entry-{name}-{identity_key}"));
    Self {
      id: DependencyId::new(),
      name,
      exposes: vec![],
      share_scope,
      request: Some(request.into()),
      version: Some(version),
      share_key: Some(share_key),
      layer,
      resource_identifier,
      enhanced: false,
      dependency_type: DependencyType::ShareContainerEntry,
    }
  }
}

#[cacheable_dyn]
impl Dependency for ContainerEntryDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &DependencyCategory::Esm
  }

  fn dependency_type(&self) -> &DependencyType {
    &self.dependency_type
  }

  fn get_layer(&self) -> Option<&rspack_core::ModuleLayer> {
    self.layer.as_ref()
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
impl ModuleDependency for ContainerEntryDependency {
  fn request(&self) -> &rspack_core::Request {
    self.request.as_ref().unwrap_or(&self.resource_identifier)
  }
}

impl AsContextDependency for ContainerEntryDependency {}
impl AsDependencyCodeGeneration for ContainerEntryDependency {}
