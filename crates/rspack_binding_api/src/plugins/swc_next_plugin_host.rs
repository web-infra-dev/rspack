use napi::bindgen_prelude::{Buffer, Promise};
use napi_derive::napi;
use rspack_error::{Result, error};
use rspack_loader_swc_next::{ResolvedSwcNextPlugin, SwcNextJsPluginHost};
use tokio::sync::oneshot;

use crate::{
  compiler_scoped_tsfn::CompilerScopedTsFnHandle,
  js_tasks::{JsTask, dispatcher_for_owner},
};

#[napi(object, object_from_js = false)]
#[derive(Clone, Debug)]
pub struct JsSwcNextPluginDescriptor {
  pub path: String,
  pub module_type: Option<String>,
}

impl From<ResolvedSwcNextPlugin> for JsSwcNextPluginDescriptor {
  fn from(value: ResolvedSwcNextPlugin) -> Self {
    Self {
      path: value.path,
      module_type: value.module_type,
    }
  }
}

#[napi]
pub struct JsSwcNextResolvePlanRequest {
  plugins: Vec<JsSwcNextPluginDescriptor>,
  result: Option<oneshot::Sender<Result<Buffer>>>,
}

impl JsSwcNextResolvePlanRequest {
  pub(crate) fn new(
    plugins: Vec<ResolvedSwcNextPlugin>,
  ) -> (Self, oneshot::Receiver<Result<Buffer>>) {
    let (result, reply) = oneshot::channel();
    (
      Self {
        plugins: plugins.into_iter().map(Into::into).collect(),
        result: Some(result),
      },
      reply,
    )
  }

  pub(crate) fn new_direct(plugins: Vec<ResolvedSwcNextPlugin>) -> Self {
    Self {
      plugins: plugins.into_iter().map(Into::into).collect(),
      result: None,
    }
  }

  pub(crate) fn take_result(&mut self) -> Option<oneshot::Sender<Result<Buffer>>> {
    self.result.take()
  }
}

#[napi]
impl JsSwcNextResolvePlanRequest {
  #[napi(getter)]
  pub fn plugins(&self) -> Vec<JsSwcNextPluginDescriptor> {
    self.plugins.clone()
  }
}

#[napi]
pub struct JsSwcNextRunPassRequest {
  plugins: Vec<JsSwcNextPluginDescriptor>,
  pass_index: u32,
  source: String,
  ast_buffer: Option<Vec<u8>>,
  semantic_buffer: Option<Vec<u8>>,
  source_map: bool,
  result: Option<oneshot::Sender<Result<Buffer>>>,
}

impl JsSwcNextRunPassRequest {
  pub(crate) fn new(
    plugins: Vec<ResolvedSwcNextPlugin>,
    pass_index: u32,
    source: String,
    ast_buffer: Vec<u8>,
    semantic_buffer: Option<Vec<u8>>,
    source_map: bool,
  ) -> (Self, oneshot::Receiver<Result<Buffer>>) {
    let (result, reply) = oneshot::channel();
    (
      Self {
        plugins: plugins.into_iter().map(Into::into).collect(),
        pass_index,
        source,
        ast_buffer: Some(ast_buffer),
        semantic_buffer,
        source_map,
        result: Some(result),
      },
      reply,
    )
  }

  pub(crate) fn new_direct(
    plugins: Vec<ResolvedSwcNextPlugin>,
    pass_index: u32,
    source: String,
    ast_buffer: Vec<u8>,
    semantic_buffer: Option<Vec<u8>>,
    source_map: bool,
  ) -> Self {
    Self {
      plugins: plugins.into_iter().map(Into::into).collect(),
      pass_index,
      source,
      ast_buffer: Some(ast_buffer),
      semantic_buffer,
      source_map,
      result: None,
    }
  }

  pub(crate) fn take_result(&mut self) -> Option<oneshot::Sender<Result<Buffer>>> {
    self.result.take()
  }
}

#[napi]
impl JsSwcNextRunPassRequest {
  #[napi(getter)]
  pub fn plugins(&self) -> Vec<JsSwcNextPluginDescriptor> {
    self.plugins.clone()
  }

  #[napi(getter)]
  pub fn pass_index(&self) -> u32 {
    self.pass_index
  }

  #[napi(getter)]
  pub fn source(&self) -> String {
    self.source.clone()
  }

  #[napi(getter)]
  pub fn source_map(&self) -> bool {
    self.source_map
  }

  #[napi]
  pub fn take_ast_buffer(&mut self) -> Buffer {
    Buffer::from(self.ast_buffer.take().unwrap_or_default())
  }

  #[napi]
  pub fn take_semantic_buffer(&mut self) -> Option<Buffer> {
    self.semantic_buffer.take().map(Buffer::from)
  }
}

pub(crate) type SwcNextMainThreadRunner = CompilerScopedTsFnHandle<JsTask, Promise<Buffer>>;

#[derive(Debug)]
pub(crate) struct ParallelV2SwcNextPluginHost {
  compiler_thread_id: u32,
  main_runner: Option<SwcNextMainThreadRunner>,
}

impl ParallelV2SwcNextPluginHost {
  pub(crate) fn new(compiler_thread_id: u32, main_runner: Option<SwcNextMainThreadRunner>) -> Self {
    Self {
      compiler_thread_id,
      main_runner,
    }
  }
}

#[async_trait::async_trait]
impl SwcNextJsPluginHost for ParallelV2SwcNextPluginHost {
  async fn resolve_plan(&self, plugins: Vec<ResolvedSwcNextPlugin>) -> Result<Vec<u8>> {
    if !cfg!(target_family = "wasm")
      && let Some(dispatcher) = dispatcher_for_owner(self.compiler_thread_id)
    {
      let (request, reply) = JsSwcNextResolvePlanRequest::new(plugins);
      dispatcher.dispatch_worker(JsTask::SwcNextResolvePlan { request });
      let buffer = reply
        .await
        .map_err(|_| error!("Parallel-v2 swc-next plugin plan task was cancelled"))??;
      return Ok(buffer.to_vec());
    }

    if let Some(main_runner) = &self.main_runner {
      let request = JsSwcNextResolvePlanRequest::new_direct(plugins);
      let buffer = main_runner
        .call_with_promise(JsTask::SwcNextResolvePlan { request })
        .await?;
      return Ok(buffer.to_vec());
    }

    Err(error!(
      "No parallel-v2 JS task workers or main-thread fallback runner are available for builtin:swc-next-loader plugins"
    ))
  }

  async fn run_pass(
    &self,
    plugins: Vec<ResolvedSwcNextPlugin>,
    pass_index: u32,
    source: String,
    ast_buffer: Vec<u8>,
    semantic_buffer: Option<Vec<u8>>,
    source_map: bool,
  ) -> Result<Vec<u8>> {
    if !cfg!(target_family = "wasm")
      && let Some(dispatcher) = dispatcher_for_owner(self.compiler_thread_id)
    {
      let (request, reply) = JsSwcNextRunPassRequest::new(
        plugins,
        pass_index,
        source,
        ast_buffer,
        semantic_buffer,
        source_map,
      );
      dispatcher.dispatch_worker(JsTask::SwcNextRunPass { request });
      let buffer = reply
        .await
        .map_err(|_| error!("Parallel-v2 swc-next plugin pass task was cancelled"))??;
      return Ok(buffer.to_vec());
    }

    if let Some(main_runner) = &self.main_runner {
      let request = JsSwcNextRunPassRequest::new_direct(
        plugins,
        pass_index,
        source,
        ast_buffer,
        semantic_buffer,
        source_map,
      );
      let buffer = main_runner
        .call_with_promise(JsTask::SwcNextRunPass { request })
        .await?;
      return Ok(buffer.to_vec());
    }

    Err(error!(
      "No parallel-v2 JS task workers or main-thread fallback runner are available for builtin:swc-next-loader plugins"
    ))
  }
}
