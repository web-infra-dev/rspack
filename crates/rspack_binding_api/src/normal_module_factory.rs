use napi::{
  Env,
  bindgen_prelude::{Object, ToNapiValue},
};
use napi_derive::napi;
use rspack_core::{ModuleFactoryCreateData, NormalModuleCreateData, Request};
use rustc_hash::FxHashMap as HashMap;
use serde::Serialize;

use crate::resource_data::JsResourceData;

#[napi(object, object_from_js = false)]
pub struct JsResolveForSchemeArgs {
  pub resource_data: JsResourceData,
  pub scheme: String,
}

#[napi(object, object_to_js = false)]
pub struct JsResourceDataUpdate {
  pub resource: String,
  pub path: Option<String>,
  pub query: Option<String>,
  pub fragment: Option<String>,
}

pub type JsResolveForSchemeOutput = (Option<bool>, JsResourceDataUpdate);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[napi(object)]
pub struct ContextInfo {
  pub issuer: String,
  pub issuer_layer: Option<String>,
}

impl ToNapiValue for &ContextInfo {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    unsafe {
      let env_wrapper = Env::from(env);
      let mut obj = Object::new(&env_wrapper)?;
      obj.set("issuer", &val.issuer)?;
      if let Some(issuer_layer) = &val.issuer_layer {
        obj.set("issuerLayer", issuer_layer)?;
      }
      ToNapiValue::to_napi_value(env, obj)
    }
  }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[napi(object)]
pub struct JsCreateData {
  pub context: Option<String>,
  pub request: String,
  pub user_request: String,
  pub resource: String,
}

impl From<&NormalModuleCreateData> for JsCreateData {
  fn from(value: &NormalModuleCreateData) -> Self {
    Self {
      context: value.context.as_ref().map(ToString::to_string),
      request: value.request.clone(),
      user_request: value
        .user_request
        .clone()
        .unwrap_or_else(|| value.resource_resolve_data().resource().to_owned()),
      resource: value.resource_resolve_data().resource().to_owned(),
    }
  }
}

impl JsCreateData {
  pub fn update_nmf_data(self, create_data: &mut NormalModuleCreateData) {
    create_data.context = self.context.map(Into::into);
    create_data.request = self.request;
    create_data.user_request = Some(self.user_request);
    create_data.update_resource_data(self.resource);
  }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[napi(object)]
pub struct JsResolveData {
  pub request: String,
  pub context: String,
  pub context_info: ContextInfo,
  /// The import attributes of the dependency that triggered this resolution, read-only.
  pub attributes: Option<HashMap<String, String>>,
  pub create_data: Option<JsCreateData>,
}

impl JsResolveData {
  pub fn from_nmf_data(
    data: &ModuleFactoryCreateData,
    create_data: Option<&NormalModuleCreateData>,
  ) -> Self {
    JsResolveData {
      request: data.request.to_string(),
      context: data.context.to_string(),
      context_info: ContextInfo {
        issuer: data
          .issuer
          .as_ref()
          .map_or_default(|issuer| issuer.to_string()),
        issuer_layer: data.issuer_layer.clone(),
      },
      attributes: data
        .dependencies
        .first()
        .and_then(|dependency| dependency.get_attributes())
        .map(|attributes| {
          attributes
            .iter()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
        }),
      create_data: create_data.map(JsCreateData::from),
    }
  }

  pub fn update_nmf_data(
    self,
    data: &mut ModuleFactoryCreateData,
    create_data: Option<&mut NormalModuleCreateData>,
  ) {
    if data.request.as_str() != self.request {
      data.request = Request::parse(&self.request);
    }
    data.context = self.context.into();
    if let Some(new_data) = self.create_data
      && let Some(create_data) = create_data
    {
      new_data.update_nmf_data(create_data);
    }
  }
}

#[napi(object, object_from_js = false)]
pub struct JsNormalModuleFactoryCreateModuleArgs {
  pub dependency_type: String,
  pub raw_request: String,
  pub resource_resolve_data: JsResourceData,
  pub context: String,
  pub match_resource: Option<String>,
}
