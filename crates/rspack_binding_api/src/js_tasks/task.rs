use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use rspack_core::{
  CompilationId, CompilerId, CompilerOptions, LoaderContext, ModuleExecutorHandle, ResolverFactory,
  RunnerContext,
};
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio::sync::oneshot;

use crate::{
  error::RspackResultToNapiResultExt,
  module_bridge,
  options::raw_resolve::{
    RawResolveOptionsWithDependencyType, normalize_raw_resolve_options_with_dependency_type,
  },
  plugins::js_loader::{JsLoaderRunRequest, JsLoaderRunResult, JsWorkerLoaderContext},
  resolver::JsResolver,
};

pub(crate) enum JsTask {
  Loader(LoaderTask),
}

impl JsTask {
  pub(super) async fn run(self, worker: &DynThreadsafeFunction) {
    match self {
      Self::Loader(task) => task.run(worker).await,
    }
  }

  pub(super) fn fail(self, message: &str) {
    match self {
      Self::Loader(task) => task.fail(message),
    }
  }
}

struct LoaderTaskPayload {
  request: Option<JsLoaderRunRequest>,
  compiler_id: CompilerId,
  compilation_id: CompilationId,
  compiler_thread_id: u32,
  options: Arc<CompilerOptions>,
  compiler_loader_options: Option<Arc<[u8]>>,
  experiments_css: Option<bool>,
  resolver_factory: Arc<ResolverFactory>,
  module_executor: Option<ModuleExecutorHandle>,
}

pub(crate) struct LoaderTask {
  payload: LoaderTaskPayload,
  result: oneshot::Sender<Result<JsLoaderRunResult>>,
}

impl LoaderTask {
  pub(crate) fn try_from_loader_context(
    loader_context: &mut LoaderContext<RunnerContext>,
    execution_span: std::ops::Range<usize>,
    compiler_thread_id: u32,
    compiler_loader_options: Option<&std::result::Result<Arc<[u8]>, String>>,
    experiments_css: Option<bool>,
  ) -> Result<(Self, oneshot::Receiver<Result<JsLoaderRunResult>>)> {
    for item in &loader_context.loader_items[execution_span.clone()] {
      if let Some(Err(err)) = item
        .metadata()
        .and_then(|metadata| metadata.serialized_options.as_ref())
      {
        return Err(error!("{err}"));
      }
    }
    let compiler_loader_options = match compiler_loader_options {
      Some(Ok(bytes)) => Some(Arc::clone(bytes)),
      Some(Err(err)) => return Err(error!("{err}")),
      None => None,
    };
    let compiler_id = loader_context.context.compiler_id;
    let compilation_id = loader_context.context.compilation_id;
    let options = Arc::clone(&loader_context.context.options);
    let resolver_factory = Arc::clone(&loader_context.context.resolver_factory);
    let module_executor = loader_context.context.module_executor.clone();
    let request =
      JsLoaderRunRequest::try_from_loader_context(loader_context, execution_span, true, true)?;
    let (result, reply) = oneshot::channel();
    Ok((
      Self {
        payload: LoaderTaskPayload {
          request: Some(request),
          compiler_id,
          compilation_id,
          compiler_thread_id,
          options,
          compiler_loader_options,
          experiments_css,
          resolver_factory,
          module_executor,
        },
        result,
      },
      reply,
    ))
  }

  async fn run(self, worker: &DynThreadsafeFunction) {
    let Self { payload, result } = self;
    let outcome = worker
      .call_with_promise(JsLoaderTask {
        payload: Some(payload),
      })
      .await;
    let _ = result.send(outcome);
  }

  fn fail(self, message: &str) {
    let _ = self.result.send(Err(error!("{message}")));
  }
}

#[napi]
pub struct JsLoaderTask {
  payload: Option<LoaderTaskPayload>,
}

impl JsLoaderTask {
  fn payload(&self) -> napi::Result<&LoaderTaskPayload> {
    self
      .payload
      .as_ref()
      .ok_or_else(|| napi::Error::from_reason("Loader task has already been disposed"))
  }

  fn payload_mut(&mut self) -> napi::Result<&mut LoaderTaskPayload> {
    self
      .payload
      .as_mut()
      .ok_or_else(|| napi::Error::from_reason("Loader task has already been disposed"))
  }
}

#[napi]
impl JsLoaderTask {
  #[napi]
  pub fn take_request(&mut self) -> napi::Result<JsLoaderRunRequest> {
    if !super::is_worker_subscribed() {
      return Err(napi::Error::from_reason("JS task subscription has closed"));
    }
    self
      .payload_mut()?
      .request
      .take()
      .ok_or_else(|| napi::Error::from_reason("Loader task request has already been taken"))
  }

  #[napi(getter)]
  pub fn context<'env>(&self, env: &'env Env) -> napi::Result<JsWorkerLoaderContext<'env>> {
    let payload = self.payload()?;
    JsWorkerLoaderContext::new(
      env,
      payload.compiler_id,
      payload.compilation_id,
      payload.compiler_thread_id,
      &payload.options,
      payload.compiler_loader_options.as_deref(),
      payload.experiments_css,
    )
  }

  #[napi]
  pub fn get_resolver(
    &self,
    raw: Option<RawResolveOptionsWithDependencyType>,
  ) -> napi::Result<JsResolver> {
    let payload = self.payload()?;
    let options =
      normalize_raw_resolve_options_with_dependency_type(raw, false).to_napi_result()?;
    Ok(JsResolver::new(payload.resolver_factory.get(options)))
  }

  #[allow(clippy::too_many_arguments)]
  #[napi(
    ts_args_type = "request: string, layer: string | undefined, publicPath: JsFilename | undefined, baseUri: string | undefined, originalModule: string, originalModuleContext: string | undefined | null, callback: (err?: Error, res?: JsExecuteModuleResult) => void"
  )]
  pub fn import_module<'a>(
    &self,
    env: &'a Env,
    request: String,
    layer: Option<String>,
    public_path: Option<Unknown<'a>>,
    base_uri: Option<String>,
    original_module: String,
    original_module_context: Option<String>,
    callback: Function<'static>,
  ) -> napi::Result<()> {
    let module_executor = self.payload()?.module_executor.clone().ok_or_else(|| {
      napi::Error::from_reason("Module executor is not available for this loader task")
    })?;
    let import_guard = super::spawn_import_loop()?;
    crate::module_executor::run_import_module(
      env,
      module_executor,
      request,
      layer,
      public_path,
      base_uri,
      original_module,
      original_module_context,
      callback,
      Some(move |_: &Env, _: &mut crate::utils::CallbackResult<_>| {
        drop(import_guard);
      }),
    )
    .map_err(|err| napi::Error::from_reason(err.reason))
  }

  #[napi(ts_args_type = "module?: Module")]
  pub fn dispose(&mut self, env: &Env, module: Option<Object<'_>>) -> napi::Result<()> {
    self.payload = None;
    if let Some(module) = module {
      unsafe { module_bridge::unwrap(env.raw(), module.raw())? }.revoke_direct_access();
    }
    Ok(())
  }
}
