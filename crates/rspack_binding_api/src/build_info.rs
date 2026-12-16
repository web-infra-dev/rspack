use std::{
  cell::RefCell,
  ptr,
  rc::{Rc, Weak},
  sync::LazyLock,
};

use napi::{
  Either, Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, BufferSlice, FromNapiMutRef, FromNapiValue, JsObjectValue, Object, ToNapiValue,
    ValidateNapiValue,
  },
};
use rspack_core::{
  CompilationAssets, CompilerId, Extras, FreezeLock, ModuleIdentifier, SerializedJsValue,
  WeakBindingCell,
};
use rspack_intern::{Atom, IndexAtomMap};
use rspack_napi::unknown_to_json_value;
use rustc_hash::FxHashSet;
use serde::{
  Serialize, Serializer,
  de::{DeserializeSeed, Error as _, SeqAccess, Visitor},
  ser::{Error as _, SerializeMap},
};
use serde_json::value::RawValue;

use crate::{module::ModuleHandle, shared_properties::define_shared_properties, symbols};

enum AssetsBackend {
  Cell(WeakBindingCell<FreezeLock<CompilationAssets>>),
  Worker {
    module: Weak<ModuleHandle>,
    identifier: ModuleIdentifier,
  },
}

// Record<string, Source>
#[napi]
pub struct Assets {
  backend: AssetsBackend,
}

impl Assets {
  pub fn new(i: WeakBindingCell<FreezeLock<CompilationAssets>>) -> Self {
    Self {
      backend: AssetsBackend::Cell(i),
    }
  }

  fn new_worker(module: Weak<ModuleHandle>, identifier: ModuleIdentifier) -> Self {
    Self {
      backend: AssetsBackend::Worker { module, identifier },
    }
  }

  fn with_ref<T>(&self, f: impl FnOnce(&CompilationAssets) -> napi::Result<T>) -> napi::Result<T> {
    match &self.backend {
      AssetsBackend::Cell(cell) => match cell.upgrade() {
        Some(reference) => {
          let assets = reference.as_ref().read();
          f(&assets)
        }
        None => Err(napi::Error::from_reason(
          "Unable to access assets. The assets has been dropped by Rust.".to_string(),
        )),
      },
      AssetsBackend::Worker { module, identifier } => {
        let Some(module) = module.upgrade() else {
          return Err(napi::Error::from_reason(format!(
            "Unable to access module with id = {identifier} now. The module have been removed on the Rust side."
          )));
        };
        module.with_local_ref(|module| {
          let assets = module.build_info().assets.read();
          f(&assets)
        })
      }
    }
  }
}

#[napi]
impl Assets {
  #[napi]
  pub fn keys<'a>(&self, env: &'a Env) -> napi::Result<Vec<JsString<'a>>> {
    self.with_ref(|assets| {
      assets
        .keys()
        .map(|s| env.create_string(s))
        .collect::<napi::Result<Vec<JsString>>>()
    })
  }
}

static KNOWN_BUILD_INFO_FIELD_NAMES: LazyLock<FxHashSet<&'static str>> = LazyLock::new(|| {
  FxHashSet::from_iter(vec![
    "assets",
    "fileDependencies",
    "contextDependencies",
    "missingDependencies",
    "buildDependencies",
  ])
});

const MAX_REUSED_JSON_BUFFER_CAPACITY: usize = 64 * 1024;
const DIRECT_NAPI_MAX_FIELDS: usize = 3;
const DIRECT_NAPI_MAX_ENTRY_BYTES: usize = 256;
const DIRECT_NAPI_MAX_ARRAY_LEN: usize = 8;
const INLINE_JSON_MAX_ENTRY_BYTES: usize = 512;
const INLINE_JSON_MAX_TOTAL_BYTES: usize = 1024;

thread_local! {
  static BUILD_INFO_JSON_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[napi]
pub struct KnownBuildInfo {
  module: Weak<ModuleHandle>,
  compiler_id: CompilerId,
  identifier: ModuleIdentifier,
  worker: bool,
}

impl KnownBuildInfo {
  fn new(module: &Rc<ModuleHandle>) -> Self {
    Self {
      module: Rc::downgrade(module),
      compiler_id: module.compiler_id,
      identifier: module.identifier,
      worker: module.is_worker(),
    }
  }

  pub fn get_jsobject(self, env: &Env) -> napi::Result<Object<'_>> {
    let raw_env = env.raw();
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, self)? };
    Ok(Object::from_raw(raw_env, napi_val))
  }

  fn with_ref<T>(
    &self,
    f: impl FnOnce(&dyn rspack_core::Module) -> napi::Result<T>,
  ) -> napi::Result<T> {
    if let Some(module) = self.module.upgrade() {
      return module.with_local_ref(f);
    }
    if self.worker {
      return Err(napi::Error::from_reason(format!(
        "Unable to access module with id = {} now. The module have been removed on the Rust side.",
        self.identifier
      )));
    }
    ModuleHandle::with_module_by_id(self.compiler_id, &self.identifier, |_, module| f(module))
  }

  fn with_mut<T>(
    &self,
    f: impl FnOnce(&mut dyn rspack_core::Module) -> napi::Result<T>,
  ) -> napi::Result<T> {
    if let Some(module) = self.module.upgrade() {
      return module.with_mut(f);
    }
    Err(napi::Error::from_reason(format!(
      "Unable to modify module with id = {}. Currently, you can only modify the module in the loader in Rspack.",
      self.identifier
    )))
  }
}

// KnownBuildInfo & Record<string, any>
pub struct BuildInfo<'a> {
  module: &'a Rc<ModuleHandle>,
}

impl<'a> BuildInfo<'a> {
  pub(crate) fn new(module: &'a Rc<ModuleHandle>) -> Self {
    Self { module }
  }

  pub fn get_jsobject(self, env: &Env) -> napi::Result<Object<'_>> {
    let raw_env = env.raw();
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, self)? };
    Ok(Object::from_raw(raw_env, napi_val))
  }
}

fn create_known_private_properties(env: &Env, properties: &mut Vec<Property>) -> napi::Result<()> {
  properties.push(
    Property::new()
      .with_name(env, env.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?)?
      .with_getter_closure(|env, this| {
        let reflector = {
          // Native references do not escape this synchronous borrow scope.
          let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
          let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
          if wrapped_value.worker {
            return Err(napi::Error::from_reason(format!(
              "Unable to access module with id = {} now. The module have been removed on the Rust side.",
              wrapped_value.identifier
            )));
          }
          wrapped_value.with_ref(|module| Ok(module.build_info().assets.reflector()))?
        };
        unsafe { ToNapiValue::to_napi_value(env.raw(), reflector) }
      })
      .with_property_attributes(PropertyAttributes::Configurable),
  );

  properties.push(
    Property::new()
      .with_name(
        env,
        env.symbol_for(symbols::BUILD_INFO_FILE_DEPENDENCIES_SYMBOL)?,
      )?
      .with_getter_closure(|env, this| {
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        let env_ref = &env;
        let result = wrapped_value.with_ref(|module| {
          module
            .build_info()
            .dependencies
            .file
            .iter()
            .map(|dependency| env_ref.create_string(dependency.as_str()))
            .collect::<napi::Result<Vec<JsString>>>()
        });
        unsafe { ToNapiValue::to_napi_value(env.raw(), result) }
      })
      .with_property_attributes(PropertyAttributes::Configurable),
  );

  properties.push(
    Property::new()
      .with_name(
        env,
        env.symbol_for(symbols::BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL)?,
      )?
      .with_getter_closure(|env, this| {
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        let env_ref = &env;
        let result = wrapped_value.with_ref(|module| {
          module
            .build_info()
            .dependencies
            .context
            .iter()
            .map(|dependency| env_ref.create_string(dependency.as_str()))
            .collect::<napi::Result<Vec<JsString>>>()
        });
        unsafe { ToNapiValue::to_napi_value(env.raw(), result) }
      })
      .with_property_attributes(PropertyAttributes::Configurable),
  );

  properties.push(
    Property::new()
      .with_name(
        env,
        env.symbol_for(symbols::BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL)?,
      )?
      .with_getter_closure(|env, this| {
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        let env_ref = &env;
        let result = wrapped_value.with_ref(|module| {
          module
            .build_info()
            .dependencies
            .missing
            .iter()
            .map(|dependency| env_ref.create_string(dependency.as_str()))
            .collect::<napi::Result<Vec<JsString>>>()
        });
        unsafe { ToNapiValue::to_napi_value(env.raw(), result) }
      })
      .with_property_attributes(PropertyAttributes::Configurable),
  );

  properties.push(
    Property::new()
      .with_name(
        env,
        env.symbol_for(symbols::BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL)?,
      )?
      .with_getter_closure(|env, this| {
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        let env_ref = &env;
        let result = wrapped_value.with_ref(|module| {
          module
            .build_info()
            .dependencies
            .build
            .iter()
            .map(|dependency| env_ref.create_string(dependency.as_str()))
            .collect::<napi::Result<Vec<JsString>>>()
        });
        unsafe { ToNapiValue::to_napi_value(env.raw(), result) }
      })
      .with_property_attributes(PropertyAttributes::Configurable),
  );

  Ok(())
}

pub(crate) type EncodedExtrasForJs<'env> = (Option<JsString<'env>>, Option<Vec<JsString<'env>>>);

struct DirectNapiValueSeed<'a> {
  env: &'a Env,
  allow_seq: bool,
  napi_err: &'a mut Option<napi::Error>,
}

impl DirectNapiValueSeed<'_> {
  fn fail_napi<E: serde::de::Error>(&mut self, err: napi::Error) -> E {
    *self.napi_err = Some(err);
    E::custom("napi error")
  }
}

impl<'de> DeserializeSeed<'de> for DirectNapiValueSeed<'_> {
  type Value = napi::sys::napi_value;

  fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
  where
    D: serde::Deserializer<'de>,
  {
    deserializer.deserialize_any(self)
  }
}

impl<'de> Visitor<'de> for DirectNapiValueSeed<'_> {
  type Value = napi::sys::napi_value;

  fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
    formatter.write_str("a flat JSON primitive or short primitive array")
  }

  fn visit_unit<E: serde::de::Error>(mut self) -> Result<Self::Value, E> {
    let mut val = ptr::null_mut();
    let status = unsafe { napi::sys::napi_get_null(self.env.raw(), &mut val) };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    Ok(val)
  }

  fn visit_bool<E: serde::de::Error>(mut self, v: bool) -> Result<Self::Value, E> {
    let mut val = ptr::null_mut();
    let status = unsafe { napi::sys::napi_get_boolean(self.env.raw(), v, &mut val) };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    Ok(val)
  }

  fn visit_i64<E: serde::de::Error>(mut self, v: i64) -> Result<Self::Value, E> {
    let mut val = ptr::null_mut();
    let status = if let Ok(i) = i32::try_from(v) {
      unsafe { napi::sys::napi_create_int32(self.env.raw(), i, &mut val) }
    } else {
      unsafe { napi::sys::napi_create_double(self.env.raw(), v as f64, &mut val) }
    };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    Ok(val)
  }

  fn visit_u64<E: serde::de::Error>(mut self, v: u64) -> Result<Self::Value, E> {
    let mut val = ptr::null_mut();
    let status = if let Ok(i) = u32::try_from(v) {
      unsafe { napi::sys::napi_create_uint32(self.env.raw(), i, &mut val) }
    } else {
      unsafe { napi::sys::napi_create_double(self.env.raw(), v as f64, &mut val) }
    };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    Ok(val)
  }

  fn visit_f64<E: serde::de::Error>(mut self, v: f64) -> Result<Self::Value, E> {
    let mut val = ptr::null_mut();
    let status = unsafe { napi::sys::napi_create_double(self.env.raw(), v, &mut val) };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    Ok(val)
  }

  fn visit_str<E: serde::de::Error>(mut self, v: &str) -> Result<Self::Value, E> {
    match self.env.create_string(v) {
      Ok(js_str) => Ok(js_str.raw()),
      Err(err) => Err(self.fail_napi(err)),
    }
  }

  fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self::Value, A::Error> {
    if !self.allow_seq {
      return Err(A::Error::custom("nested array"));
    }
    let mut elements = [ptr::null_mut(); DIRECT_NAPI_MAX_ARRAY_LEN];
    let mut len = 0usize;
    while let Some(elem) = seq.next_element_seed(DirectNapiValueSeed {
      env: self.env,
      allow_seq: false,
      napi_err: self.napi_err,
    })? {
      if len >= DIRECT_NAPI_MAX_ARRAY_LEN {
        return Err(A::Error::custom("array too large"));
      }
      elements[len] = elem;
      len += 1;
    }
    let raw_env = self.env.raw();
    let mut arr = ptr::null_mut();
    let status = unsafe { napi::sys::napi_create_array_with_length(raw_env, len, &mut arr) };
    if status != napi::sys::Status::napi_ok {
      return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
    }
    for (idx, elem) in elements[..len].iter().enumerate() {
      let status = unsafe { napi::sys::napi_set_element(raw_env, arr, idx as u32, *elem) };
      if status != napi::sys::Status::napi_ok {
        return Err(self.fail_napi(napi::Error::from_status(napi::Status::from(status))));
      }
    }
    Ok(arr)
  }
}

fn try_json_to_direct_napi_value(
  env: &Env,
  json: &str,
) -> napi::Result<Option<napi::sys::napi_value>> {
  let bytes = json.as_bytes();
  if bytes.is_empty() || bytes.len() > DIRECT_NAPI_MAX_ENTRY_BYTES || bytes[0] == b'{' {
    return Ok(None);
  }
  if bytes[0] == b'"' && bytes.len() >= 2 && bytes[bytes.len() - 1] == b'"' {
    let inner = &json[1..json.len() - 1];
    if !inner
      .as_bytes()
      .iter()
      .any(|&b| b == b'\\' || b == b'"' || b < 0x20)
    {
      return Ok(Some(env.create_string(inner)?.raw()));
    }
  } else if json == "true" || json == "false" {
    let mut val = ptr::null_mut();
    let status = unsafe { napi::sys::napi_get_boolean(env.raw(), bytes[0] == b't', &mut val) };
    if status != napi::sys::Status::napi_ok {
      return Err(napi::Error::from_status(napi::Status::from(status)));
    }
    return Ok(Some(val));
  } else if json == "null" {
    let mut val = ptr::null_mut();
    let status = unsafe { napi::sys::napi_get_null(env.raw(), &mut val) };
    if status != napi::sys::Status::napi_ok {
      return Err(napi::Error::from_status(napi::Status::from(status)));
    }
    return Ok(Some(val));
  }

  let mut napi_err = None;
  let mut de = serde_json::Deserializer::from_str(json);
  let seed = DirectNapiValueSeed {
    env,
    allow_seq: true,
    napi_err: &mut napi_err,
  };
  match seed.deserialize(&mut de) {
    Ok(val) if de.end().is_ok() => Ok(Some(val)),
    Ok(_) => Ok(None),
    Err(_) => {
      if let Some(err) = napi_err {
        Err(err)
      } else {
        Ok(None)
      }
    }
  }
}

fn try_define_direct_napi_extras(
  env: &Env,
  extras: &Extras,
  target: Object<'_>,
) -> napi::Result<bool> {
  let len = extras.len();
  if len == 0 || len > DIRECT_NAPI_MAX_FIELDS {
    return Ok(false);
  }

  let attrs = napi::sys::PropertyAttributes::writable
    | napi::sys::PropertyAttributes::enumerable
    | napi::sys::PropertyAttributes::configurable;
  let mut descriptors = [napi::sys::napi_property_descriptor {
    utf8name: ptr::null(),
    name: ptr::null_mut(),
    method: None,
    getter: None,
    setter: None,
    value: ptr::null_mut(),
    attributes: attrs,
    data: ptr::null_mut(),
  }; DIRECT_NAPI_MAX_FIELDS];

  let mut count = 0usize;
  for (key, value) in extras.iter() {
    let Some(json) = value.as_json() else {
      return Ok(false);
    };
    let Some(napi_val) = try_json_to_direct_napi_value(env, json)? else {
      return Ok(false);
    };
    let key_js = env.create_string(key.as_str())?;
    descriptors[count].name = key_js.raw();
    descriptors[count].value = napi_val;
    count += 1;
  }

  let status = unsafe {
    napi::sys::napi_define_properties(env.raw(), target.raw(), count, descriptors.as_ptr())
  };
  if status != napi::sys::Status::napi_ok {
    return Err(napi::Error::from_status(napi::Status::from(status)));
  }
  Ok(true)
}

struct InlineJsonSlice<'a>(&'a [(&'a str, &'a str)]);

impl Serialize for InlineJsonSlice<'_> {
  fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
  where
    S: Serializer,
  {
    let mut map = serializer.serialize_map(Some(self.0.len()))?;
    for &(key, json) in self.0 {
      let raw = serde_json::from_str::<&RawValue>(json).map_err(S::Error::custom)?;
      map.serialize_entry(key, raw)?;
    }
    map.end()
  }
}

fn serialize_to_js_string<'env, T: Serialize + ?Sized>(
  env: &'env Env,
  value: &T,
) -> napi::Result<JsString<'env>> {
  BUILD_INFO_JSON_BUFFER.with(|buffer| {
    let mut buf = buffer.borrow_mut();
    buf.clear();
    let res = serde_json::to_writer(&mut *buf, value)
      .map_err(|err| {
        napi::Error::from_reason(format!("Failed to serialize buildInfo extras JSON: {err}"))
      })
      .and_then(|()| {
        let json = std::str::from_utf8(&buf).map_err(|err| {
          napi::Error::from_reason(format!(
            "Failed to encode buildInfo extras JSON as UTF-8: {err}"
          ))
        })?;
        env.create_string(json)
      });
    buf.clear();
    if buf.capacity() > MAX_REUSED_JSON_BUFFER_CAPACITY {
      buf.shrink_to(MAX_REUSED_JSON_BUFFER_CAPACITY);
    }
    res
  })
}

fn hydrate_or_encode_extras<'env>(
  env: &'env Env,
  extras: &Extras,
  target: Object<'_>,
) -> napi::Result<EncodedExtrasForJs<'env>> {
  if extras.is_empty() || try_define_direct_napi_extras(env, extras, target)? {
    return Ok((None, None));
  }

  let mut all_json_inline = true;
  let mut has_inline_json = false;
  let mut inline_total_bytes = 0usize;
  let mut extra_keys: Option<Vec<JsString<'env>>> = None;

  for (key, value) in extras.iter() {
    match value {
      SerializedJsValue::Json(json) => {
        let next_total = inline_total_bytes.saturating_add(json.len());
        if json.len() <= INLINE_JSON_MAX_ENTRY_BYTES && next_total <= INLINE_JSON_MAX_TOTAL_BYTES {
          inline_total_bytes = next_total;
          has_inline_json = true;
        } else {
          all_json_inline = false;
          extra_keys
            .get_or_insert_with(Vec::new)
            .push(env.create_string(key.as_str())?);
        }
      }
      SerializedJsValue::Buffer(_) => {
        extra_keys
          .get_or_insert_with(Vec::new)
          .push(env.create_string(key.as_str())?);
      }
    }
  }

  let inline_json = if !has_inline_json {
    None
  } else if all_json_inline {
    Some(serialize_to_js_string(env, extras)?)
  } else {
    let mut inline_entries = Vec::new();
    let mut total_bytes = 0usize;
    for (key, value) in extras.iter() {
      if let SerializedJsValue::Json(json) = value {
        let next_total = total_bytes.saturating_add(json.len());
        if json.len() <= INLINE_JSON_MAX_ENTRY_BYTES && next_total <= INLINE_JSON_MAX_TOTAL_BYTES {
          total_bytes = next_total;
          inline_entries.push((key.as_str(), json.as_ref()));
        }
      }
    }
    Some(serialize_to_js_string(
      env,
      &InlineJsonSlice(&inline_entries),
    )?)
  };

  Ok((inline_json, extra_keys))
}

pub(crate) fn hydrate_or_encode_extras_for_js<'env>(
  env: &'env Env,
  reference: &Rc<ModuleHandle>,
  target: Object<'_>,
) -> napi::Result<EncodedExtrasForJs<'env>> {
  reference
    .with_local_ref(|module| hydrate_or_encode_extras(env, &module.build_info().extras, target))
}

pub(crate) fn write_extras_out<'env>(
  extras_out: &mut Array<'env>,
  encoded: EncodedExtrasForJs<'env>,
) -> napi::Result<()> {
  let (inline_json, extra_keys) = encoded;
  if let Some(json) = inline_json {
    extras_out.set(0, json)?;
  }
  if let Some(keys) = extra_keys
    && let Err(err) = extras_out.set(1, keys)
  {
    let _ = extras_out.set(0, ());
    return Err(err);
  }
  Ok(())
}

#[napi(ts_args_type = "buildInfo: KnownBuildInfo, key: string")]
pub fn build_info_get_extra<'env>(
  env: &'env Env,
  build_info: Object<'_>,
  key: String,
) -> napi::Result<Option<Either<JsString<'env>, BufferSlice<'env>>>> {
  unsafe {
    <&KnownBuildInfo>::validate(env.raw(), build_info.raw())?;
  }
  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let this: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(env.raw(), build_info.raw())? };
  this.with_ref(|module| {
    let Some(value) = module.build_info().extras.get(key.as_str()) else {
      return Ok(None);
    };
    match value {
      SerializedJsValue::Json(json) => Ok(Some(Either::A(env.create_string(json)?))),
      SerializedJsValue::Buffer(bytes) => Ok(Some(Either::B(BufferSlice::copy_from(env, bytes)?))),
    }
  })
}

#[napi(
  ts_args_type = "buildInfo: KnownBuildInfo, keepKeys?: Array<string>, bufferKeys?: Array<string>, bufferValues?: Array<Buffer>, jsonKeys?: Array<string>, jsonValues?: Array<string>"
)]
pub fn build_info_commit_extras(
  env: &Env,
  build_info: Object<'_>,
  keep_keys: Option<Vec<String>>,
  buffer_keys: Option<Vec<String>>,
  buffer_values: Option<Vec<BufferSlice<'_>>>,
  json_keys: Option<Vec<String>>,
  json_values: Option<Vec<String>>,
) -> napi::Result<()> {
  unsafe {
    <&KnownBuildInfo>::validate(env.raw(), build_info.raw())?;
  }
  let buffer_len = match (&buffer_keys, &buffer_values) {
    (Some(keys), Some(values)) if keys.len() == values.len() => keys.len(),
    (None, None) => 0,
    _ => {
      return Err(napi::Error::from_reason(
        "Invalid buildInfo extras Buffer payload: keys and values length mismatch".to_string(),
      ));
    }
  };
  let json_len = match (&json_keys, &json_values) {
    (Some(keys), Some(values)) if keys.len() == values.len() => keys.len(),
    (None, None) => 0,
    _ => {
      return Err(napi::Error::from_reason(
        "Invalid buildInfo extras JSON payload: keys and values length mismatch".to_string(),
      ));
    }
  };

  let mut new_extras = IndexAtomMap::with_capacity(buffer_len + json_len);
  if let (Some(keys), Some(values)) = (buffer_keys, buffer_values) {
    for (key, value) in keys.into_iter().zip(values) {
      new_extras.insert(
        Atom::from(key),
        SerializedJsValue::from_buffer(value.as_ref()),
      );
    }
  }
  if let (Some(keys), Some(values)) = (json_keys, json_values) {
    for (key, json) in keys.into_iter().zip(values) {
      new_extras.insert(Atom::from(key), SerializedJsValue::from_json(json));
    }
  }

  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let this: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(env.raw(), build_info.raw())? };
  this.with_mut(|module| {
    let extras_store = &mut module.build_result_mut().build_info_mut().extras;
    if let Some(keep_keys) = keep_keys {
      if new_extras.is_empty()
        && keep_keys.len() == extras_store.len()
        && keep_keys
          .iter()
          .all(|k| extras_store.contains_key(k.as_str()))
      {
        return Ok(());
      }
      let mut merged = IndexAtomMap::with_capacity(keep_keys.len() + new_extras.len());
      for key in keep_keys {
        if let Some(existing) = extras_store.remove(key.as_str()) {
          merged.insert(Atom::from(key), existing);
        }
      }
      for (key, value) in new_extras {
        merged.insert(key, value);
      }
      extras_store.replace(merged);
    } else if new_extras.is_empty() {
      if !extras_store.is_empty() {
        extras_store.clear();
      }
    } else {
      extras_store.replace(new_extras);
    }
    Ok(())
  })
}

impl ToNapiValue for BuildInfo<'_> {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    unsafe {
      let env_wrapper = Env::from_raw(env);
      let known = KnownBuildInfo::new(val.module);
      let napi_val = ToNapiValue::to_napi_value(env, known)?;
      let mut object = Object::from_raw(env, napi_val);

      define_shared_properties::<KnownBuildInfo>(&env_wrapper, object, || {
        let mut properties = Vec::with_capacity(6);
        create_known_private_properties(&env_wrapper, &mut properties)?;

        let commit_custom_fields_fn: napi::bindgen_prelude::Function<'_, (), ()> = env_wrapper
          .create_function_from_closure("commitCustomFieldsToRust", |ctx| {
            let object = ctx.this::<Object>()?;
            let env = ctx.env;
            <&KnownBuildInfo>::validate(env.raw(), object.raw())?;
            // Reading custom properties can invoke user getters that re-enter
            // BuildInfo or the module cache. Finish that work before borrowing either.
            let mut extras = IndexAtomMap::default();
            let names = Array::from_unknown(object.get_property_names()?.to_unknown())?;
            for index in 0..names.len() {
              if let Some(name) = names.get::<String>(index)?
                && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
              {
                let value = object.get_named_property::<Unknown>(&name)?;
                if let Some(json_value) = unknown_to_json_value(value)? {
                  let serialized =
                    SerializedJsValue::from_serialize(&json_value).map_err(|err| {
                      napi::Error::from_reason(format!(
                        "Failed to serialize buildInfo extra value: {err}"
                      ))
                    })?;
                  extras.insert(Atom::from(name), serialized);
                }
              }
            }

            let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
            let this: &mut KnownBuildInfo =
              FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
            this.with_mut(|module| {
              module
                .build_result_mut()
                .build_info_mut()
                .extras
                .replace(extras);
              Ok(())
            })
          })?;

        properties.push(
          Property::new()
            .with_name(
              &env_wrapper,
              env_wrapper.symbol_for(symbols::COMMIT_CUSTOM_FIELDS_SYMBOL)?,
            )?
            .with_value(&commit_custom_fields_fn)
            .with_property_attributes(PropertyAttributes::Configurable),
        );
        Ok(properties)
      })?;

      if val.module.is_worker() {
        // Install the worker-scoped Assets wrapper before exposing buildInfo so
        // worker reads avoid the shared BindingCell reflector and still work
        // if JS freezes or seals buildInfo.
        let assets = Assets::new_worker(Rc::downgrade(val.module), val.module.identifier);
        let raw_assets = ToNapiValue::to_napi_value(env, assets)?;
        object.define_properties(&[Property::new()
          .with_name(
            &env_wrapper,
            env_wrapper.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?,
          )?
          .with_value(&Object::from_raw(env, raw_assets))
          .with_property_attributes(PropertyAttributes::Configurable)])?;
      }

      Ok(napi_val)
    }
  }
}
