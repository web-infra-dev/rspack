use std::sync::Arc;

use napi::{
  Either,
  bindgen_prelude::{Function, ToNapiValue},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_core::Resolver;
use rspack_paths::Utf8Path as Path;

use crate::{error::ErrorCode, utils::callbackify};

pub struct SharedDescriptionFileData(Arc<serde_json::Value>);

impl ToNapiValue for SharedDescriptionFileData {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> napi::Result<napi_value> {
    unsafe { ToNapiValue::to_napi_value(env, val.0.as_ref()) }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsResolveResponse {
  pub error: Option<String>,
  pub request: Option<JsResolveRequest>,
  pub file_dependencies: Vec<String>,
  pub missing_dependencies: Vec<String>,
}

#[napi(object, object_from_js = false)]
pub struct JsResolveRequest {
  pub path: String,
  pub query: String,
  pub fragment: String,
  #[napi(ts_type = "unknown")]
  pub description_file_data: Option<SharedDescriptionFileData>,
  pub description_file_path: Option<String>,
}

impl From<rspack_core::Resource> for JsResolveRequest {
  fn from(value: rspack_core::Resource) -> Self {
    let (description_file_path, description_file_data) =
      value.description_data.map(|data| data.into_parts()).unzip();
    Self {
      path: value.path.as_str().to_owned(),
      query: value.query,
      fragment: value.fragment,
      description_file_data: description_file_data.map(SharedDescriptionFileData),
      description_file_path: description_file_path.map(|path| path.into_string()),
    }
  }
}

#[napi]
#[derive(Debug)]
pub struct JsResolver {
  resolver: Arc<Resolver>,
}

impl JsResolver {
  pub fn new(resolver: Arc<Resolver>) -> Self {
    Self { resolver }
  }
}
#[napi]
impl JsResolver {
  #[napi]
  pub fn resolve_sync(&self, path: String, request: String) -> napi::Result<Either<String, ()>> {
    #[allow(clippy::disallowed_methods)]
    rspack_napi::runtime::block_on(async {
      match self.resolver.resolve(Path::new(&path), &request).await {
        Ok(rspack_core::ResolveResult::Resource(resource)) => Ok(Either::A(resource.full_path())),
        Ok(rspack_core::ResolveResult::Ignored) => Ok(Either::B(())),
        Err(err) => Err(napi::Error::from_reason(format!("{err:?}"))),
      }
    })
  }

  #[napi(
    ts_args_type = "path: string, request: string, callback: (err: null | Error, res?: JsResolveResponse) => void"
  )]
  pub fn resolve(
    &self,
    path: String,
    request: String,
    f: Function<'static>,
  ) -> napi::Result<(), ErrorCode> {
    let resolver = self.resolver.clone();
    callbackify(
      f,
      async move {
        let (resolve_result, mut resolve_dependencies) = resolver
          .resolve_with_context(Path::new(&path), &request)
          .await;
        let file_dependencies: Vec<String> = resolve_dependencies
          .file_dependencies
          .drain()
          .map(|path| path.as_str().to_owned())
          .collect();
        let missing_dependencies: Vec<String> = resolve_dependencies
          .missing_dependencies
          .drain()
          .map(|path| path.as_str().to_owned())
          .collect();
        let response = match resolve_result {
          Ok(rspack_core::ResolveResult::Resource(resource)) => JsResolveResponse {
            error: None,
            request: Some(JsResolveRequest::from(resource)),
            file_dependencies,
            missing_dependencies,
          },
          Ok(rspack_core::ResolveResult::Ignored) => JsResolveResponse {
            error: None,
            request: None,
            file_dependencies,
            missing_dependencies,
          },
          Err(err) => JsResolveResponse {
            error: Some(format!("{err:?}")),
            request: None,
            file_dependencies,
            missing_dependencies,
          },
        };
        Ok(response)
      },
      None::<fn(&napi::Env, &mut _)>,
    )
  }
}
