use napi::{
  Env, JsValue,
  bindgen_prelude::{Array, Unknown},
};
use rspack_core::CompilationId;

use super::with_module_graph;
use crate::{
  module::{ModuleHandle, ModuleObject},
  module_bridge,
};

/// Read-only operations on a compilation's built module collection.
#[napi]
pub struct BuiltModules {
  compilation_id: CompilationId,
}

impl BuiltModules {
  pub(super) fn new(compilation_id: CompilationId) -> Self {
    Self { compilation_id }
  }
}

#[napi]
impl BuiltModules {
  #[napi]
  pub fn size(&self) -> napi::Result<u32> {
    with_module_graph(self.compilation_id, |compilation| {
      Ok(compilation.build_module_graph_artifact.built_modules_len() as u32)
    })
  }

  #[napi(ts_args_type = "value: Module")]
  pub fn has(&self, env: &Env, value: Unknown<'_>) -> napi::Result<bool> {
    // SAFETY: The active N-API callback roots the argument while its handle is borrowed.
    let module = unsafe { ModuleHandle::from_napi_ref(env.raw(), value.raw()) };
    with_module_graph(self.compilation_id, |compilation| {
      let Ok(module) = module else {
        return Ok(false);
      };
      if module.compiler_id != compilation.compiler_id()
        || compilation
          .module_by_identifier(&module.identifier)
          .is_none()
      {
        return Ok(false);
      }

      let affected = &compilation.build_module_graph_artifact.affected_modules;
      Ok(
        (affected.added().contains(&module.identifier)
          || affected.updated().contains(&module.identifier))
          && module_bridge::is_current_handle(module),
      )
    })
  }

  #[napi(ts_return_type = "ReadonlyArray<Module>")]
  pub fn values<'env>(&self, env: &'env Env) -> napi::Result<Array<'env>> {
    with_module_graph(self.compilation_id, |compilation| {
      let artifact = &compilation.build_module_graph_artifact;
      let module_graph = artifact.get_module_graph();
      let compiler_id = compilation.compiler_id();
      let modules = artifact
        .built_modules()
        .filter_map(|identifier| module_graph.module_by_identifier(identifier))
        .map(|module| ModuleObject::with_ref(module.as_ref(), compiler_id))
        .collect();
      Array::from_vec(env, modules)
    })
  }
}
