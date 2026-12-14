use napi::{Env, JsString, Result, bindgen_prelude::*};
use rspack_core::{NormalModule, ResourceData};
use rspack_error::Diagnosable;

use crate::{
  error::{RspackError, napi_error_from_static},
  module::ModuleHandle,
  plugins::JsLoaderDescriptor,
  resource_data::ReadonlyResourceDataWrapper,
};

impl ModuleHandle {
  fn with_normal<R>(&self, f: impl FnOnce(&rspack_core::NormalModule) -> Result<R>) -> Result<R> {
    self.with_local_ref(|module| match module.downcast_ref::<NormalModule>() {
      Some(module) => f(module),
      None => Err(napi_error_from_static("Module is not a NormalModule")),
    })
  }
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_resource<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| env.create_string(module.resource_resolved_data().resource()))
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_request<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| env.create_string(module.request()))
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_user_request<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| env.create_string(module.user_request()))
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_raw_request<'env>(
  env: &'env Env,
  module: Object<'env>,
) -> Result<JsString<'env>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| env.create_string(module.raw_request()))
}

#[napi(
  ts_args_type = "module: Module",
  ts_return_type = "Readonly<JsResourceData>"
)]
pub fn normal_module_get_resource_resolve_data(
  module: Object<'_>,
) -> Result<ReadonlyResourceDataWrapper> {
  let handle = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  handle.with_normal(|module| {
    Ok(ReadonlyResourceDataWrapper::new(
      module.resource_resolved_data().clone(),
      handle.compiler_id,
    ))
  })
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_loaders(module: Object<'_>) -> Result<Vec<JsLoaderDescriptor>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| {
    Ok(
      module
        .loaders()
        .iter()
        .map(JsLoaderDescriptor::from)
        .collect(),
    )
  })
}

#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_match_resource(module: Object<'_>) -> Result<Either<String, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|module| {
    Ok(match module.match_resource() {
      Some(resource) => Either::A(resource.resource().to_owned()),
      None => Either::B(()),
    })
  })
}
#[napi(ts_args_type = "module: Module, value: string | undefined")]
pub fn normal_module_set_match_resource(
  module: Object<'_>,
  value: Either<String, ()>,
) -> Result<()> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  if module.type_id != std::any::TypeId::of::<rspack_core::NormalModule>() {
    return Err(Error::from_reason("Module is not a NormalModule"));
  }
  let handle = module;
  if let Either::A(value) = value {
    handle.with_mut(|module| {
      let module = module
        .downcast_mut::<NormalModule>()
        .ok_or_else(|| Error::from_reason("Module is not a NormalModule"))?;
      *module.match_resource_mut() = Some(Box::new(ResourceData::parse(value)));
      Ok(())
    })?;
  }
  Ok(())
}
#[napi(ts_args_type = "module: Module")]
pub fn normal_module_get_error(module: Object<'_>) -> Result<Either<RspackError, ()>> {
  let module = unsafe { ModuleHandle::from_napi_ref(module.value().env, module.raw())? };
  module.with_normal(|normal| {
    let Some(diagnostic) = normal.error() else {
      return Ok(Either::B(()));
    };
    let error = if diagnostic.module_identifier.is_none() {
      RspackError::from_module_diagnostic(diagnostic)?
    } else {
      module
        .with_compilation(|compilation| RspackError::try_from_diagnostic(compilation, diagnostic))?
    };
    Ok(Either::A(error))
  })
}
