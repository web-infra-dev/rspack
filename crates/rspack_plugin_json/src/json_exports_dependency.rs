use json::JsonValue;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::{
  AsContextDependency, AsModuleDependency, Compilation, Dependency, DependencyCodeGeneration,
  DependencyId, ExportNameOrSpec, ExportSpec, ExportsInfoArtifact, ExportsOfExportsSpec,
  ExportsSpec, ModuleGraph, ModuleGraphCacheArtifact, RuntimeSpec,
};
use rspack_hash::{RspackHash, RspackHasher};
use rspack_util::itoa;

#[cacheable]
#[derive(Debug)]
pub struct JsonExportsDependency {
  id: DependencyId,
  exports_depth: u32,
}

impl JsonExportsDependency {
  pub fn new(exports_depth: u32) -> Self {
    Self {
      id: DependencyId::new(),
      exports_depth,
    }
  }

  fn data<'a>(&self, module_graph: &'a ModuleGraph) -> &'a JsonValue {
    module_graph
      .get_parent_module(&self.id)
      .and_then(|identifier| module_graph.module_by_identifier(identifier))
      .and_then(|module| module.build_info().json_data.as_ref())
      .expect("JSON export dependency should have parent JSON module data")
  }
}

#[cacheable_dyn]
impl Dependency for JsonExportsDependency {
  fn id(&self) -> &rspack_core::DependencyId {
    &self.id
  }

  fn get_exports(
    &self,
    module_graph: &ModuleGraph,
    _mg_cache: &ModuleGraphCacheArtifact,
    _exports_info_artifact: &ExportsInfoArtifact,
  ) -> Option<ExportsSpec> {
    Some(ExportsSpec {
      exports: get_exports_from_data(self.data(module_graph), self.exports_depth, 1)
        .map_or(ExportsOfExportsSpec::NoExports, ExportsOfExportsSpec::Names),
      ..Default::default()
    })
  }

  fn could_affect_referencing_module(&self) -> rspack_core::AffectType {
    rspack_core::AffectType::False
  }
}

impl AsModuleDependency for JsonExportsDependency {}
impl AsContextDependency for JsonExportsDependency {}

#[cacheable_dyn]
impl DependencyCodeGeneration for JsonExportsDependency {
  fn update_hash(
    &self,
    hasher: &mut RspackHasher,
    compilation: &Compilation,
    _runtime: Option<&RuntimeSpec>,
  ) {
    let module_graph = compilation.get_module_graph();
    self.data(module_graph).to_string().hash(hasher);
  }
}

fn get_exports_from_data(
  data: &JsonValue,
  exports_depth: u32,
  cur_depth: u32,
) -> Option<Vec<ExportNameOrSpec>> {
  if cur_depth > exports_depth {
    return None;
  }
  let ret = match data {
    JsonValue::Null
    | JsonValue::Short(_)
    | JsonValue::String(_)
    | JsonValue::Number(_)
    | JsonValue::Boolean(_) => {
      return None;
    }
    JsonValue::Object(obj) => obj
      .iter()
      .map(|(k, v)| {
        ExportNameOrSpec::ExportSpec(ExportSpec {
          name: k.into(),
          can_mangle: Some(true),
          exports: get_exports_from_data(v, exports_depth, cur_depth + 1),
          ..Default::default()
        })
      })
      .collect::<Vec<_>>(),
    JsonValue::Array(arr) => {
      if arr.len() > 100 {
        return None;
      }
      arr
        .iter()
        .enumerate()
        .map(|(i, item)| {
          let mut i_buffer = itoa::Buffer::new();
          let i_str = i_buffer.format(i);
          ExportNameOrSpec::ExportSpec(ExportSpec {
            name: i_str.into(),
            // Arrays are emitted by position, so an index must keep its name. Single characters
            // are never renamed, and if no index were mangleable, the objects in the array would
            // not be mangled either.
            can_mangle: Some(i < 10),
            exports: get_exports_from_data(item, exports_depth, cur_depth + 1),
            ..Default::default()
          })
        })
        .collect::<Vec<_>>()
    }
  };
  Some(ret)
}
