use rspack_cacheable::{
  cacheable, cacheable_dyn,
  with::{AsCacheable, AsOption, AsVec},
};
use rspack_util::json_stringify;

use super::AffectType;
use crate::{
  AsContextDependency, AsDependencyCodeGeneration, Context, ContextModule, ContextNameSpaceObject,
  ContextTypePrefix, Dependency, DependencyCategory, DependencyId, DependencyType,
  ExportsInfoArtifact, ImportAttributes, ModuleDependency, ModuleGraph, ModuleGraphCacheArtifact,
  ModuleLayer, ReferencedExport, ReferencedSpecifier, ResourceIdentifier, RuntimeSpecRef,
  create_commonjs_require_referenced_exports, create_dynamic_import_referenced_exports,
  create_exports_object_referenced, create_referenced_exports_by_referenced_specifiers,
};

#[cacheable]
#[derive(Debug)]
pub struct ContextElementDependency {
  pub id: DependencyId,
  pub weak: bool,
  pub request: String,
  pub user_request: String,
  pub category: DependencyCategory,
  pub context: Context,
  pub layer: Option<ModuleLayer>,
  pub resource_identifier: ResourceIdentifier,
  #[cacheable(with=AsOption<AsVec<AsCacheable>>)]
  pub referenced_specifiers: Option<Vec<ReferencedSpecifier>>,
  pub dependency_type: DependencyType,
  pub attributes: Option<ImportAttributes>,
}

impl ContextElementDependency {
  pub fn create_resource_identifier(
    resource: &str,
    path: &str,
    attributes: Option<&ImportAttributes>,
  ) -> ResourceIdentifier {
    let mut ident = format!("context{resource}|{path}");
    if let Some(attributes) = attributes {
      ident += &json_stringify(&attributes);
    }
    ident.into()
  }
}

#[cacheable_dyn]
impl Dependency for ContextElementDependency {
  fn id(&self) -> &DependencyId {
    &self.id
  }

  fn category(&self) -> &DependencyCategory {
    &self.category
  }

  fn dependency_type(&self) -> &DependencyType {
    &self.dependency_type
  }

  fn get_context(&self) -> Option<&Context> {
    Some(&self.context)
  }

  fn get_layer(&self) -> Option<&ModuleLayer> {
    self.layer.as_ref()
  }

  fn get_attributes(&self) -> Option<&ImportAttributes> {
    self.attributes.as_ref()
  }

  fn resource_identifier(&self) -> Option<&str> {
    Some(&self.resource_identifier)
  }

  fn get_referenced_exports(
    &self,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
    _runtime: Option<RuntimeSpecRef<'_>>,
  ) -> Vec<ReferencedExport> {
    if let Some(referenced_specifiers) = &self.referenced_specifiers {
      let Some(parent_module) = module_graph
        .get_parent_module(&self.id)
        .and_then(|id| module_graph.module_by_identifier(id))
        .and_then(|m| m.downcast_ref::<ContextModule>())
      else {
        return create_exports_object_referenced();
      };
      if parent_module
        .get_context_options()
        .phase
        .is_some_and(|phase| phase.is_source())
      {
        return create_exports_object_referenced();
      }
      let Some(imported_module) = module_graph.get_module_by_dependency_id(&self.id) else {
        return create_exports_object_referenced();
      };
      let is_strict = matches!(
        parent_module.get_context_options().namespace_object,
        ContextNameSpaceObject::Strict
      );
      let exports_type = imported_module.get_exports_type(
        module_graph,
        module_graph_cache,
        exports_info_artifact,
        is_strict,
      );
      let exports_info = exports_info_artifact.get_exports_info_data(&imported_module.identifier());
      if matches!(
        self.dependency_type,
        DependencyType::ContextElement(ContextTypePrefix::Import)
      ) {
        create_dynamic_import_referenced_exports(
          referenced_specifiers,
          exports_type,
          module_graph,
          exports_info_artifact,
          exports_info,
        )
      } else if parent_module
        .get_context_options()
        .namespace_object
        .is_false()
      {
        create_commonjs_require_referenced_exports(
          referenced_specifiers,
          exports_type,
          exports_info_artifact,
          exports_info,
        )
      } else {
        create_referenced_exports_by_referenced_specifiers(
          referenced_specifiers,
          exports_type,
          exports_info_artifact,
          exports_info,
        )
      }
    } else {
      create_exports_object_referenced()
    }
  }

  fn could_affect_referencing_module(&self) -> AffectType {
    AffectType::True
  }
}

#[cacheable_dyn]
impl ModuleDependency for ContextElementDependency {
  fn request(&self) -> &str {
    &self.request
  }

  fn user_request(&self) -> &str {
    &self.user_request
  }

  fn weak(&self) -> bool {
    self.weak
  }
}

impl AsDependencyCodeGeneration for ContextElementDependency {}
impl AsContextDependency for ContextElementDependency {}
