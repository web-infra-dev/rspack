use std::{rc::Rc, sync::Arc};

use napi::bindgen_prelude::*;
use rspack_core::{
  CompilationId, CompilerId, CompilerOptions, LoaderContext, ModuleExecutorHandle, ResolverFactory,
  RunnerContext,
};
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio::sync::oneshot;

use super::subscription::ImportScopeSpawner;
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
  pub(super) async fn run(
    self,
    worker: &DynThreadsafeFunction,
    import_spawner: ImportScopeSpawner,
  ) {
    match self {
      Self::Loader(task) => task.run(worker, import_spawner).await,
    }
  }

  pub(super) fn fail(self, message: &str) {
    match self {
      Self::Loader(task) => task.fail(message),
    }
  }
}

struct LoaderTaskPayload {
  request: JsLoaderRunRequest,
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
          request,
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
}

struct JsLoaderTask {
  payload: LoaderTaskPayload,
  import_spawner: ImportScopeSpawner,
}

impl ToNapiValue for JsLoaderTask {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    if val.import_spawner.is_cancelled() {
      return Err(Error::from_reason("JS task subscription has closed"));
    }
    let env = unsafe { Env::from_raw(env) };
    let mut task = Object::new(&env)?;
    task.set("type", "loader")?;

    let LoaderTaskPayload {
      request,
      compiler_id,
      compilation_id,
      compiler_thread_id,
      options,
      compiler_loader_options,
      experiments_css,
      resolver_factory,
      module_executor,
    } = val.payload;

    let request_val = unsafe { ToNapiValue::to_napi_value(env.raw(), request)? };
    let request_obj = Object::from_raw(env.raw(), request_val);
    let inputs_obj: Object = request_obj.get_named_property("inputs")?;
    let module_obj: Object = inputs_obj.get_named_property("_module")?;
    let module_handle = unsafe { module_bridge::retain_handle(env.raw(), module_obj.raw())? };
    let weak_module = Rc::downgrade(&module_handle);
    task.set("request", request_obj)?;
    task.set(
      "context",
      JsWorkerLoaderContext::new(
        &env,
        compiler_id,
        compilation_id,
        compiler_thread_id,
        &options,
        compiler_loader_options.as_deref(),
        experiments_css,
      )?,
    )?;

    let dispose = env.create_function_from_closure::<(), (), _>("dispose", move |_| {
      if let Some(handle) = weak_module.upgrade() {
        handle.revoke_direct_access();
      }
      Ok(())
    })?;
    task.set("dispose", dispose)?;

    let factory = resolver_factory;
    let get_resolver = env.create_function_from_closure::<(), JsResolver, _>(
      "getResolver",
      move |call: FunctionCallContext| {
        let raw = if call.length() > 0 {
          call.get::<Option<RawResolveOptionsWithDependencyType>>(0)?
        } else {
          None
        };
        let options =
          normalize_raw_resolve_options_with_dependency_type(raw, false).to_napi_result()?;
        Ok(JsResolver::new(factory.get(options)))
      },
    )?;
    task.set("getResolver", get_resolver)?;

    let import_spawner = val.import_spawner;
    let import_module = env.create_function_from_closure::<(), (), _>(
      "importModule",
      move |call: FunctionCallContext| -> napi::Result<()> {
        let request = call.get::<String>(0)?;
        let layer = call.get::<Option<String>>(1)?;
        let public_path = call.get::<Option<Unknown>>(2)?;
        let base_uri = call.get::<Option<String>>(3)?;
        let original_module = call.get::<String>(4)?;
        let original_module_context = call.get::<Option<String>>(5)?;
        let callback = call.get::<Function<'static>>(6)?;

        let Some(module_executor) = module_executor.clone() else {
          return Err(napi::Error::from_reason(
            "Module executor is not available for this loader task",
          ));
        };
        let import_guard = import_spawner.begin_import()?;
        crate::module_executor::run_import_module(
          call.env,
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
      },
    )?;
    task.set("importModule", import_module)?;

    Ok(task.raw())
  }
}

impl LoaderTask {
  async fn run(self, worker: &DynThreadsafeFunction, import_spawner: ImportScopeSpawner) {
    let Self { payload, result } = self;
    let outcome = worker
      .call_with_promise(JsLoaderTask {
        payload,
        import_spawner,
      })
      .await;
    let _ = result.send(outcome);
  }

  fn fail(self, message: &str) {
    let _ = self.result.send(Err(error!("{message}")));
  }
}
