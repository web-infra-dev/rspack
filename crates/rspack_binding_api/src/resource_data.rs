use std::{
  cell::RefCell,
  sync::{Arc, Weak},
};

use napi::{
  Env, JsValue, Property,
  bindgen_prelude::{Function, JavaScriptClassExt, JsObjectValue, ToNapiValue},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_core::{CompilerId, ResourceData};
use rspack_loader_runner::DescriptionData;

#[napi]
pub struct ReadonlyResourceData {
  i: Weak<ResourceData>,
  compiler_id: CompilerId,
}

impl ReadonlyResourceData {
  pub fn with_ref<R>(&self, f: impl FnOnce(&ResourceData) -> napi::Result<R>) -> napi::Result<R> {
    match self.i.upgrade() {
      Some(arc) => f(arc.as_ref()),
      None => Err(napi::Error::from_reason(
        "ResourceData has been dropped by Rust.",
      )),
    }
  }
}

#[napi]
impl ReadonlyResourceData {
  #[napi(getter, ts_return_type = "any")]
  pub fn description_file_data(&self, env: &Env) -> napi::Result<Option<napi_value>> {
    self
      .with_ref(|resource| Ok(resource.description().cloned()))?
      .map(|data| JsDescriptionFileData::new(data, self.compiler_id).into_js(env))
      .transpose()
  }

  #[napi(getter, ts_return_type = "string")]
  pub fn description_file_path(&self, env: &Env) -> napi::Result<Option<napi_value>> {
    self.with_ref(|resource_data| {
      resource_data
        .description()
        .map(|data| unsafe { ToNapiValue::to_napi_value(env.raw(), data.path().as_str()) })
        .transpose()
    })
  }
}

pub struct ReadonlyResourceDataWrapper {
  i: Arc<ResourceData>,
  compiler_id: CompilerId,
}

thread_local! {
  static RESOURCE_DATA_PROPERTIES_BUFFER: RefCell<Vec<Property>> = const { RefCell::new(Vec::new()) };
}

impl ToNapiValue for ReadonlyResourceDataWrapper {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    let env_wrapper = Env::from_raw(env);

    let resource_data = val.i;
    let template = ReadonlyResourceData {
      i: Arc::downgrade(&resource_data),
      compiler_id: val.compiler_id,
    };
    let instance = template.into_instance(&env_wrapper)?;
    let mut object = instance.as_object(&env_wrapper);

    RESOURCE_DATA_PROPERTIES_BUFFER.with(|ref_cell| {
      let mut properties = ref_cell.borrow_mut();
      properties.clear();
      properties.push(
        Property::new()
          .with_utf8_name("resource")?
          .with_value(&env_wrapper.create_string(resource_data.resource())?),
      );
      if let Some(path) = resource_data.path() {
        properties.push(
          Property::new()
            .with_utf8_name("path")?
            .with_value(&env_wrapper.create_string(path.as_str())?),
        );
      }
      if let Some(query) = resource_data.query() {
        properties.push(
          Property::new()
            .with_utf8_name("query")?
            .with_value(&env_wrapper.create_string(query)?),
        );
      }
      if let Some(fragment) = resource_data.fragment() {
        properties.push(
          Property::new()
            .with_utf8_name("fragment")?
            .with_value(&env_wrapper.create_string(fragment)?),
        );
      }
      object.define_properties(&properties)
    })?;

    Ok(object.raw())
  }
}

impl ReadonlyResourceDataWrapper {
  pub fn new(i: Arc<ResourceData>, compiler_id: CompilerId) -> Self {
    Self { i, compiler_id }
  }
}

fn create_description_file_data_reader<'env>(
  env: &'env Env,
  data: DescriptionData,
) -> napi::Result<Function<'env, Option<String>, napi_value>> {
  // Only the metadata snapshot is retained by JS, independently of the module or compiler.
  env.create_function_from_closure("readDescriptionFileData", move |ctx| {
    if ctx.length() == 0 {
      return unsafe { ToNapiValue::to_napi_value(ctx.env.raw(), data.keys()) };
    }
    // Unpaired JS surrogates cannot name a UTF-8 JSON key, including a literal U+FFFD.
    let key = ctx.first_arg::<napi::JsString>()?.into_utf16()?;
    let Ok(key) = key.as_str() else {
      return unsafe { ToNapiValue::to_napi_value(ctx.env.raw(), ()) };
    };
    match data.get([key.as_str()]) {
      Some(value) => unsafe { ToNapiValue::to_napi_value(ctx.env.raw(), value.as_ref()) },
      None => unsafe { ToNapiValue::to_napi_value(ctx.env.raw(), ()) },
    }
  })
}

pub(crate) struct LazyDescriptionFileData(DescriptionData);

impl LazyDescriptionFileData {
  pub(crate) fn new(data: DescriptionData) -> Self {
    Self(data)
  }
}

impl ToNapiValue for LazyDescriptionFileData {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> napi::Result<napi_value> {
    let data = val.0;
    if !data.is_object() {
      return unsafe { ToNapiValue::to_napi_value(env, data.json()) };
    }
    let env_wrapper = Env::from_raw(env);
    let read = create_description_file_data_reader(&env_wrapper, data)?;
    unsafe { ToNapiValue::to_napi_value(env, read) }
  }
}

pub struct JsDescriptionFileData {
  data: DescriptionData,
  compiler_id: CompilerId,
}

impl JsDescriptionFileData {
  fn new(data: DescriptionData, compiler_id: CompilerId) -> Self {
    Self { data, compiler_id }
  }

  fn into_js(self, env: &Env) -> napi::Result<napi_value> {
    let data = self.data;
    if !data.is_object() {
      return unsafe { ToNapiValue::to_napi_value(env.raw(), data.json()) };
    }
    let read = create_description_file_data_reader(env, data)?;
    let compiler = crate::upgrade_compiler(env, self.compiler_id)?;
    Ok(
      compiler
        .js_helpers
        .create_description_file_data(env, read)?
        .raw(),
    )
  }
}

impl ToNapiValue for JsDescriptionFileData {
  unsafe fn to_napi_value(env: napi::sys::napi_env, val: Self) -> napi::Result<napi_value> {
    val.into_js(&Env::from_raw(env))
  }
}

#[napi(object, object_from_js = false)]
pub struct JsResourceData {
  /// Resource with absolute path, query and fragment
  pub resource: String,
  /// Absolute resource path only
  pub path: Option<String>,
  /// Resource query with `?` prefix
  pub query: Option<String>,
  /// Resource fragment with `#` prefix
  pub fragment: Option<String>,
  #[napi(ts_type = "any")]
  pub description_file_data: Option<JsDescriptionFileData>,
  pub description_file_path: Option<String>,
}

impl JsResourceData {
  pub fn new(value: &ResourceData, compiler_id: CompilerId) -> Self {
    Self {
      resource: value.resource().to_owned(),
      path: value.path().map(|p| p.as_str().to_string()),
      fragment: value.fragment().map(|r| r.to_owned()),
      query: value.query().map(|r| r.to_owned()),
      description_file_data: value
        .description()
        .cloned()
        .map(|data| JsDescriptionFileData::new(data, compiler_id)),
      description_file_path: value
        .description()
        .map(|data| data.path().as_str().to_owned()),
    }
  }
}
