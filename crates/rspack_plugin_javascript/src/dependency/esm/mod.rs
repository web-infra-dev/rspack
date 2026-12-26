mod esm_compatibility_dependency;
mod esm_export_expression_dependency;
mod esm_export_header_dependency;
mod esm_export_imported_specifier_dependency;
mod esm_export_specifier_dependency;
mod esm_import_dependency;
mod esm_import_specifier_dependency;
mod external_module_dependency;
mod import_dependency;
mod import_eager_dependency;
mod import_meta_resolve_dependency;
mod import_meta_resolve_header_dependency;
mod import_meta_rsc_dependency;
mod import_weak_dependency;
mod provide_dependency;

use std::fmt::Write as _;

use arrayvec::ArrayString;
use rspack_core::{
  DependencyCategory, DependencyId, ExportsInfoArtifact, ImportAttributes, ImportPhase,
  ModuleGraph, ModuleGraphCacheArtifact, ReferencedExport, ReferencedSpecifier, ResourceIdentifier,
  create_dynamic_import_referenced_exports, create_exports_object_referenced,
};
use rspack_util::sort::SortExt;

pub(crate) use self::esm_import_specifier_dependency::import_specifier_conditions;
pub use self::{
  esm_compatibility_dependency::{ESMCompatibilityDependency, ESMCompatibilityDependencyTemplate},
  esm_export_expression_dependency::{
    DeclarationId, DeclarationInfo, ESMExportExpressionDependency,
    ESMExportExpressionDependencyTemplate,
  },
  esm_export_header_dependency::{ESMExportHeaderDependency, ESMExportHeaderDependencyTemplate},
  esm_export_imported_specifier_dependency::{
    ESMExportImportedSpecifierDependency, ESMExportImportedSpecifierDependencyTemplate,
  },
  esm_export_specifier_dependency::{
    ESMExportSpecifierDependency, ESMExportSpecifierDependencyTemplate,
  },
  esm_import_dependency::{
    ESMImportSideEffectDependency, ESMImportSideEffectDependencyTemplate,
    esm_import_dependency_apply,
  },
  esm_import_specifier_dependency::{
    ESMImportSpecifierDependency, ESMImportSpecifierDependencyTemplate,
  },
  external_module_dependency::{ExternalModuleDependency, ExternalModuleDependencyTemplate},
  import_dependency::{ImportDependency, ImportDependencyTemplate},
  import_eager_dependency::{ImportEagerDependency, ImportEagerDependencyTemplate},
  import_meta_resolve_dependency::{
    ImportMetaResolveDependency, ImportMetaResolveDependencyTemplate,
  },
  import_meta_resolve_header_dependency::{
    ImportMetaResolveHeaderDependency, ImportMetaResolveHeaderDependencyTemplate,
  },
  import_meta_rsc_dependency::{
    IMPORT_META_RSC_BINDING, ImportMetaRscDependency, ImportMetaRscDependencyTemplate,
  },
  import_weak_dependency::{ImportWeakDependency, ImportWeakDependencyTemplate},
  provide_dependency::{ProvideDependency, ProvideDependencyTemplate},
};

fn dynamic_import_referenced_exports(
  id: &DependencyId,
  phase: ImportPhase,
  specifiers: Option<&[ReferencedSpecifier]>,
  module_graph: &ModuleGraph,
  module_graph_cache: &ModuleGraphCacheArtifact,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Vec<ReferencedExport> {
  let Some(specifiers) = specifiers.filter(|_| !phase.is_source()) else {
    return create_exports_object_referenced();
  };
  let module = module_graph
    .get_module_by_dependency_id(id)
    .expect("should have module");
  let parent_module = module_graph
    .get_parent_module(id)
    .expect("should have parent module");
  let strict = module_graph
    .module_by_identifier(parent_module)
    .expect("should have parent module")
    .get_strict_esm_module();
  let exports_type = module.get_exports_type(
    module_graph,
    module_graph_cache,
    exports_info_artifact,
    strict,
  );
  create_dynamic_import_referenced_exports(
    specifiers,
    exports_type,
    exports_info_artifact,
    exports_info_artifact.get_exports_info_data(&module.identifier()),
  )
}

pub fn create_resource_identifier_for_esm_dependency(
  request: &str,
  phase: ImportPhase,
  attributes: Option<&ImportAttributes>,
) -> ResourceIdentifier {
  let category = DependencyCategory::Esm.as_str();
  const INLINE_CAPACITY: usize = 64;
  let len = category.len() + 1 + request.len();
  // Most imports only need the category and a short request before interning.
  if phase == ImportPhase::Evaluation && attributes.is_none() && len <= INLINE_CAPACITY {
    let mut ident = ArrayString::<INLINE_CAPACITY>::new();
    ident.push_str(category);
    ident.push('|');
    ident.push_str(request);
    return ident.as_str().into();
  }
  let mut ident = String::with_capacity(len);
  ident.push_str(category);
  ident.push('|');
  ident.push_str(request);

  if phase != ImportPhase::Evaluation {
    ident.push_str("|phase=");
    ident.push_str(phase.as_str());
  }

  let Some(attributes) = attributes else {
    return ident.into();
  };
  let mut iter = attributes.iter();
  let Some(first) = iter.next() else {
    ident.push_str("|attrs=0");
    return ident.into();
  };
  let Some(second) = iter.next() else {
    push_esm_resource_identifier_attributes(&mut ident, std::iter::once(first), 1);
    return ident.into();
  };

  let mut attrs = Vec::with_capacity(iter.size_hint().0 + 2);
  attrs.push(first);
  attrs.push(second);
  attrs.extend(iter);
  attrs.sort_insertion_by(|a, b| a.0.cmp(b.0));
  let len = attrs.len();
  push_esm_resource_identifier_attributes(&mut ident, attrs.into_iter(), len);
  ident.into()
}

fn push_esm_resource_identifier_attributes<'a>(
  ident: &mut String,
  attrs: impl Iterator<Item = (&'a str, &'a str)>,
  len: usize,
) {
  ident.push_str("|attrs=");
  write!(ident, "{len}").expect("write to String should not fail");

  for (key, value) in attrs {
    ident.reserve(key.len() + value.len() + 8);
    push_esm_resource_identifier_attribute_part(ident, key);
    push_esm_resource_identifier_attribute_part(ident, value);
  }
}

fn push_esm_resource_identifier_attribute_part(ident: &mut String, value: &str) {
  ident.push('|');
  write!(ident, "{}:", value.len()).expect("write to String should not fail");
  ident.push_str(value);
}

#[cfg(test)]
mod tests {
  use rspack_core::{ImportAttributes, ImportPhase};

  use super::create_resource_identifier_for_esm_dependency;

  #[test]
  fn creates_resource_identifier_with_sorted_import_attributes() {
    let attributes = ImportAttributes::from_iter([
      ("type".to_string(), "json".to_string()),
      ("integrity".to_string(), "sha256".to_string()),
    ]);

    let ident = create_resource_identifier_for_esm_dependency(
      "./data.json",
      ImportPhase::Evaluation,
      Some(&attributes),
    );

    assert_eq!(
      ident.to_string(),
      "esm|./data.json|attrs=2|9:integrity|6:sha256|4:type|4:json"
    );
  }

  #[test]
  fn creates_resource_identifier_without_attribute_delimiter_collisions() {
    let first_attributes = ImportAttributes::from_iter([("a".to_string(), "b|c=d".to_string())]);
    let second_attributes = ImportAttributes::from_iter([
      ("a".to_string(), "b".to_string()),
      ("c".to_string(), "d".to_string()),
    ]);

    let first = create_resource_identifier_for_esm_dependency(
      "./data.json",
      ImportPhase::Evaluation,
      Some(&first_attributes),
    );
    let second = create_resource_identifier_for_esm_dependency(
      "./data.json",
      ImportPhase::Evaluation,
      Some(&second_attributes),
    );

    assert_ne!(first, second);
  }

  #[test]
  fn creates_resource_identifier_with_import_phase() {
    let ident =
      create_resource_identifier_for_esm_dependency("./mod.wasm", ImportPhase::Source, None);

    assert_eq!(ident.to_string(), "esm|./mod.wasm|phase=source");
  }
}
