use std::sync::Arc;

use napi::{JsValue, bindgen_prelude::*};
use rspack_core::ResolverFactory;
use rspack_error::{Result, error};
use rspack_napi::threadsafe_function::DynThreadsafeFunction;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::{
  error::RspackResultToNapiResultExt,
  options::raw_resolve::normalize_raw_resolve_options_with_dependency_type,
  plugins::js_loader::JsLoaderContext, resolver::JsResolver,
};

pub(crate) enum JsTask {
  Loader(LoaderTask),
}

impl JsTask {
  pub(super) async fn run(self, worker: &DynThreadsafeFunction, cancel: CancellationToken) {
    match self {
      Self::Loader(task) => task.run(worker, cancel).await,
    }
  }

  pub(super) fn fail(self, message: &str) {
    match self {
      Self::Loader(task) => task.fail(message),
    }
  }
}

pub(crate) struct LoaderTask {
  pub context: JsLoaderContext,
  pub compiler_id: u32,
  pub compiler_thread_id: u32,
  pub resolver_factory: Option<Arc<ResolverFactory>>,
  pub result: oneshot::Sender<Result<JsLoaderContext>>,
}

struct JsLoaderTask {
  context: JsLoaderContext,
  compiler_id: u32,
  compiler_thread_id: u32,
  resolver_factory: Option<Arc<ResolverFactory>>,
  cancel: CancellationToken,
}

impl ToNapiValue for JsLoaderTask {
  unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
    if val.cancel.is_cancelled() {
      return Err(Error::from_reason("JS task subscription has closed"));
    }
    let env = Env::from_raw(env);
    let mut task = Object::new(&env)?;
    task.set("type", "loader")?;
    task.set("context", val.context)?;
    task.set("compilerId", val.compiler_id)?;
    task.set("compilerThreadId", val.compiler_thread_id)?;
    if let Some(factory) = val.resolver_factory {
      let get_resolver: Function<Unknown, JsResolver> =
        env.create_function_from_closure("getResolver", move |call| {
          let options =
            normalize_raw_resolve_options_with_dependency_type(Some(call.get(0)?), false)
              .to_napi_result()?;
          Ok(JsResolver::new(factory.get(options)))
        })?;
      task.set("getResolver", get_resolver)?;
    }
    Ok(task.raw())
  }
}

impl LoaderTask {
  async fn run(self, worker: &DynThreadsafeFunction, cancel: CancellationToken) {
    let Self {
      context,
      compiler_id,
      compiler_thread_id,
      resolver_factory,
      result,
    } = self;
    let outcome = worker
      .call_with_promise(JsLoaderTask {
        context,
        compiler_id,
        compiler_thread_id,
        resolver_factory,
        cancel,
      })
      .await;
    let _ = result.send(outcome);
  }

  fn fail(self, message: &str) {
    let _ = self.result.send(Err(error!("{message}")));
  }
}
