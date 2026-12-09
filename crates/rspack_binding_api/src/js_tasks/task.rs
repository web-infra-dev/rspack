use std::{fmt::Debug, rc::Rc, sync::Arc};

use napi::{JsValue, bindgen_prelude::*};
use rspack_core::{
  Filename, FilenameFn, LocalFilenameFn, ModuleExecutorHandle, PathData, PublicPath,
  ResolverFactory,
};
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::{DynThreadsafeFunction, ThreadsafeFunction};
use tokio::sync::oneshot;

use super::subscription::ImportScopeSpawner;
use crate::{
  asset::AssetInfo,
  error::RspackResultToNapiResultExt,
  module_bridge,
  options::raw_resolve::{
    RawResolveOptionsWithDependencyType, normalize_raw_resolve_options_with_dependency_type,
  },
  path_data::JsPathData,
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

pub(crate) struct LoaderTask {
  pub request: JsLoaderRunRequest,
  pub context: JsWorkerLoaderContext,
  pub resolver_factory: Arc<ResolverFactory>,
  pub module_executor: Option<ModuleExecutorHandle>,
  pub result: oneshot::Sender<Result<JsLoaderRunResult>>,
}

struct JsLoaderTask {
  request: JsLoaderRunRequest,
  context: JsWorkerLoaderContext,
  resolver_factory: Arc<ResolverFactory>,
  module_executor: Option<ModuleExecutorHandle>,
  import_spawner: ImportScopeSpawner,
}

struct WorkerFilenameFn(ThreadsafeFunction<FnArgs<(JsPathData, Option<AssetInfo>)>, String>);

impl Debug for WorkerFilenameFn {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("WorkerFilenameFn").finish()
  }
}

#[async_trait::async_trait]
impl LocalFilenameFn for WorkerFilenameFn {
  async fn call(
    &self,
    path_data: &PathData,
    asset_info: Option<&rspack_core::AssetInfo>,
  ) -> rspack_error::Result<String> {
    self
      .0
      .call_with_sync(
        (
          JsPathData::from_worker_path_data(*path_data),
          asset_info.cloned().map(AssetInfo::from),
        )
          .into(),
      )
      .await
  }
}

impl FilenameFn for WorkerFilenameFn {}

fn parse_worker_public_path(env: &Env, value: Unknown<'_>) -> napi::Result<Option<PublicPath>> {
  match value.get_type()? {
    ValueType::Undefined | ValueType::Null => Ok(None),
    ValueType::String => {
      let s = unsafe { String::from_napi_value(env.raw(), value.raw()) }?;
      Ok(Some(PublicPath::from(s)))
    }
    ValueType::Function => {
      let tsfn: ThreadsafeFunction<FnArgs<(JsPathData, Option<AssetInfo>)>, String> =
        unsafe { ThreadsafeFunction::from_napi_value(env.raw(), value.raw()) }?;
      let filename_fn: Arc<dyn FilenameFn> = Arc::new(WorkerFilenameFn(tsfn));
      Ok(Some(PublicPath::Filename(Filename::from(filename_fn))))
    }
    _ => Err(napi::Error::new(
      Status::InvalidArg,
      "Expected publicPath to be a string or function",
    )),
  }
}

impl ToNapiValue for JsLoaderTask {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    if val.import_spawner.is_cancelled() {
      return Err(Error::from_reason("JS task subscription has closed"));
    }
    let env = unsafe { Env::from_raw(env) };
    let mut task = Object::new(&env)?;
    task.set("type", "loader")?;

    let request_val = unsafe { ToNapiValue::to_napi_value(env.raw(), val.request)? };
    let request_obj = Object::from_raw(env.raw(), request_val);
    let inputs_obj: Object = request_obj.get_named_property("inputs")?;
    let module_obj: Object = inputs_obj.get_named_property("_module")?;
    let module_handle = unsafe { module_bridge::retain_handle(env.raw(), module_obj.raw())? };
    let weak_module = Rc::downgrade(&module_handle);
    task.set("request", request_obj)?;
    task.set("context", val.context)?;

    let dispose = env.create_function_from_closure::<(), (), _>("dispose", move |_| {
      if let Some(handle) = weak_module.upgrade() {
        handle.revoke_direct_access();
      }
      Ok(())
    })?;
    task.set("dispose", dispose)?;

    let factory = val.resolver_factory;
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

    let module_executor = val.module_executor;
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

        let public_path = match public_path {
          Some(value) => parse_worker_public_path(call.env, value)?,
          None => None,
        };
        let Some(module_executor) = module_executor.clone() else {
          return Err(napi::Error::from_reason(
            "Module executor is not available for this loader task",
          ));
        };
        let import_guard = import_spawner.begin_import()?;
        crate::module_executor::run_import_module(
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
    let Self {
      request,
      context,
      resolver_factory,
      module_executor,
      result,
    } = self;
    let outcome = worker
      .call_with_promise(JsLoaderTask {
        request,
        context,
        resolver_factory,
        module_executor,
        import_spawner,
      })
      .await;
    let _ = result.send(outcome);
  }

  fn fail(self, message: &str) {
    let _ = self.result.send(Err(error!("{message}")));
  }
}
