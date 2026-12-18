use napi::{Either, Result};
use napi_derive::napi;
use rspack_core::{Compilation, CompilationId, ModuleId, RuntimeSpec, SourceType};

use crate::{
  async_dependency_block::AsyncDependenciesBlock,
  chunk::{Chunk, ChunkWrapper},
  chunk_group::ChunkGroupWrapper,
  module::{ModuleObject, ModuleObjectRef},
  module_graph::require_module_graph,
  runtime::JsRuntimeSpec,
  with_compilation,
};

pub type JsModuleId = Either<String, u32>;

pub fn to_js_module_id(module_id: &ModuleId) -> JsModuleId {
  if let Some(id) = module_id.as_number() {
    JsModuleId::B(id)
  } else {
    JsModuleId::A(module_id.to_string())
  }
}

#[napi]
pub struct ChunkGraph {
  compilation_id: CompilationId,
}

impl ChunkGraph {
  pub fn new(compilation: &Compilation) -> Self {
    ChunkGraph {
      compilation_id: compilation.id(),
    }
  }

  fn with_compilation<R>(
    &self,
    f: impl FnOnce(&Compilation) -> napi::Result<R>,
  ) -> napi::Result<R> {
    with_compilation(self.compilation_id, f)
  }
}

#[napi]
impl ChunkGraph {
  #[napi(ts_return_type = "boolean")]
  pub fn has_chunk_entry_dependent_chunks(&self, chunk: &Chunk) -> Result<bool> {
    self.with_compilation(|compilation| {
      Ok(
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .has_chunk_entry_dependent_chunks(
            &chunk.chunk_ukey,
            &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
          ),
      )
    })
  }

  #[napi(ts_return_type = "Module[]")]
  pub fn get_chunk_modules(&self, chunk: &Chunk) -> Result<Vec<ModuleObject>> {
    self.with_compilation(|compilation| {
      let module_graph = require_module_graph(compilation)?;
      let modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .collect_chunk_modules(&chunk.chunk_ukey, module_graph);

      Ok(
        modules
          .iter()
          .map(|module| ModuleObject::with_ref(module.as_ref(), compilation.compiler_id()))
          .collect::<Vec<_>>(),
      )
    })
  }

  #[napi(ts_return_type = "Iterable<Module>")]
  pub fn get_chunk_modules_iterable(&self, chunk: &Chunk) -> Result<Vec<ModuleObject>> {
    self.get_chunk_modules(chunk)
  }

  #[napi(ts_return_type = "Iterable<Module>")]
  pub fn get_chunk_entry_modules_iterable(&self, chunk: &Chunk) -> Result<Vec<ModuleObject>> {
    self.with_compilation(|compilation| {
      let module_graph = require_module_graph(compilation)?;
      let modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_entry_modules(&chunk.chunk_ukey);
      Ok(
        modules
          .iter()
          .filter_map(|module| module_graph.module_by_identifier(module))
          .map(|module| ModuleObject::with_ref(module.as_ref(), compilation.compiler_id()))
          .collect::<Vec<_>>(),
      )
    })
  }

  #[napi(ts_return_type = "number")]
  pub fn get_number_of_entry_modules(&self, chunk: &Chunk) -> Result<u32> {
    self.with_compilation(|compilation| {
      Ok(
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_number_of_entry_modules(&chunk.chunk_ukey) as u32,
      )
    })
  }

  #[napi(ts_return_type = "Chunk[]")]
  pub fn get_chunk_entry_dependent_chunks_iterable(
    &self,
    chunk: &Chunk,
  ) -> Result<Vec<ChunkWrapper>> {
    self.with_compilation(|compilation| {
      let chunks = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_entry_dependent_chunks_iterable(
          &chunk.chunk_ukey,
          &compilation.build_chunk_graph_artifact.chunk_by_ukey,
          &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
        );

      Ok(
        chunks
          .into_iter()
          .map(|c| ChunkWrapper::new(c, compilation))
          .collect::<Vec<_>>(),
      )
    })
  }

  #[napi(ts_return_type = "Module[]")]
  pub fn get_chunk_modules_iterable_by_source_type(
    &self,
    chunk: &Chunk,
    source_type: String,
  ) -> Result<Vec<ModuleObject>> {
    self.with_compilation(|compilation| {
      let module_graph = require_module_graph(compilation)?;

      let chunk_modules = compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .get_chunk_modules_by_source_type(
          &chunk.chunk_ukey,
          SourceType::from(source_type.as_str()),
          module_graph,
        );

      Ok(
        chunk_modules
          .into_iter()
          .map(|module| ModuleObject::with_ref(module, compilation.compiler_id()))
          .collect(),
      )
    })
  }

  #[napi(ts_args_type = "module: Module", ts_return_type = "Chunk[]")]
  pub fn get_module_chunks(&self, module: ModuleObjectRef) -> Result<Vec<ChunkWrapper>> {
    self.with_compilation(|compilation| {
      Ok(
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_module_chunks(module.identifier)
          .iter()
          .map(|chunk| ChunkWrapper::new(*chunk, compilation))
          .collect(),
      )
    })
  }

  #[napi(
    ts_args_type = "module: Module",
    ts_return_type = "string | number | null"
  )]
  pub fn get_module_id(&self, module: ModuleObjectRef) -> napi::Result<Option<JsModuleId>> {
    self.with_compilation(|compilation| {
      Ok(
        rspack_core::ChunkGraph::get_module_id(&compilation.module_ids_artifact, module.identifier)
          .map(to_js_module_id),
      )
    })
  }

  #[napi(
    js_name = "_getModuleHash",
    ts_args_type = "module: Module, runtime: string | string[] | undefined"
  )]
  pub fn get_module_hash(
    &self,
    js_module: ModuleObjectRef,
    js_runtime: JsRuntimeSpec,
  ) -> napi::Result<Option<String>> {
    self.with_compilation(|compilation| {
      let Some(js_runtime) = js_runtime else {
        return Ok(None);
      };
      let runtime = match js_runtime {
        Either::A(name) => RuntimeSpec::lookup_name(&compilation.runtime_names, &name),
        Either::B(names) => {
          RuntimeSpec::lookup_names(&compilation.runtime_names, names.iter().map(String::as_str))
        }
      };
      let Some(runtime) = runtime else {
        return Ok(None);
      };
      Ok(
        rspack_core::ChunkGraph::get_module_hash(compilation, js_module.identifier, &runtime)
          .map(|hash| hash.encoded().to_string()),
      )
    })
  }

  #[napi(ts_return_type = "ChunkGroup | null")]
  pub fn get_block_chunk_group(
    &self,
    js_block: &AsyncDependenciesBlock,
  ) -> napi::Result<Option<ChunkGroupWrapper>> {
    self.with_compilation(|compilation| {
      if !js_block.is_current(compilation) {
        return Ok(None);
      }
      Ok(
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_block_chunk_group(
            &js_block.block_id,
            &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
          )
          .map(|chunk_group| ChunkGroupWrapper::new(chunk_group.ukey, compilation)),
      )
    })
  }
}
