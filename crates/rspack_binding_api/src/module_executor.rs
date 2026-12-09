use napi::{Env, JsValue, ValueType, bindgen_prelude::*};
use napi_derive::napi;
use rspack_core::{ModuleExecutorHandle, ModuleIdentifier};
use rspack_tasks::within_compiler_context;

use crate::{
  compilation::JsExecuteModuleResult,
  compiler_scoped_tsfn::CompilerScopedTsFnManager,
  error::ErrorCode,
  filename::JsFilename,
  utils::{CallbackError, CallbackResult, callbackify},
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_import_module<'a, Cleanup>(
  env: &'a Env,
  handle: ModuleExecutorHandle,
  request: String,
  layer: Option<String>,
  public_path: Option<Unknown<'a>>,
  base_uri: Option<String>,
  original_module: String,
  original_module_context: Option<String>,
  callback: Function<'static>,
  cleanup: Option<Cleanup>,
) -> Result<(), ErrorCode>
where
  Cleanup: FnOnce(&Env, &mut CallbackResult<JsExecuteModuleResult>) + 'static,
{
  let (tsfn_manager, public_path) = if let Some(public_path) = public_path {
    let is_function = public_path
      .get_type()
      .map_err(|err| napi::Error::new(err.status.into(), err.reason))?
      == ValueType::Function;
    let tsfn_manager = is_function.then(CompilerScopedTsFnManager::new);
    let parse_public_path = || unsafe { JsFilename::from_napi_value(env.raw(), public_path.raw()) };
    let public_path = match &tsfn_manager {
      Some(tsfn_manager) => tsfn_manager.scope(parse_public_path),
      None => parse_public_path(),
    }
    .map_err(|err| napi::Error::new(err.status.into(), err.reason))?;
    (tsfn_manager, Some(public_path.into()))
  } else {
    (None, None)
  };
  let compiler_context = handle.compiler_context().clone();
  callbackify(
    callback,
    within_compiler_context(compiler_context, async move {
      let res = handle
        .import_module(
          request,
          layer,
          public_path,
          base_uri,
          original_module_context.map(rspack_core::Context::from),
          ModuleIdentifier::from(original_module),
        )
        .await
        .map_err(|error| CallbackError::from_diagnostic(error, false))?;

      Ok(
        JsExecuteModuleResult::try_from(res)
          .map_err(|err| napi::Error::new(err.status.into(), err.reason))?,
      )
    }),
    Some(
      move |env: &Env, res: &mut CallbackResult<JsExecuteModuleResult>| {
        drop(tsfn_manager);
        if let Some(cleanup) = cleanup {
          cleanup(env, res);
        }
      },
    ),
  )
}

#[allow(clippy::too_many_arguments)]
#[napi(
  ts_args_type = "handle: ExternalObject<'ModuleExecutorHandle'>, request: string, layer: string | undefined, publicPath: JsFilename | undefined, baseUri: string | undefined, originalModule: string, originalModuleContext: string | undefined | null, callback: (err?: Error | null, res?: JsExecuteModuleResult) => void"
)]
pub fn import_module<'a>(
  env: &'a Env,
  handle: &External<ModuleExecutorHandle>,
  request: String,
  layer: Option<String>,
  public_path: Option<Unknown<'a>>,
  base_uri: Option<String>,
  original_module: String,
  original_module_context: Option<String>,
  callback: Function<'static>,
) -> Result<(), ErrorCode> {
  run_import_module(
    env,
    (**handle).clone(),
    request,
    layer,
    public_path,
    base_uri,
    original_module,
    original_module_context,
    callback,
    None::<fn(&Env, &mut CallbackResult<JsExecuteModuleResult>)>,
  )
}
