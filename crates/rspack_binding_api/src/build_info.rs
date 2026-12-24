use std::{
  rc::{Rc, Weak},
  sync::{
    LazyLock,
    atomic::{AtomicU64, Ordering},
  },
};

use napi::{
  Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, BufferSlice, Either, FromNapiMutRef, FromNapiValue, JsObjectValue, Object, ToNapiValue,
    ValidateNapiValue,
  },
};
use rspack_core::{
  CompilationAssets, CompilerId, Extras, FreezeLock, ModuleIdentifier, SerializedJsValue,
  WeakBindingCell,
};
use rustc_hash::FxHashSet;

use crate::{module::ModuleHandle, shared_properties::define_shared_properties, symbols};

static NEXT_BUILD_INFO_EXTRAS_VERSION: AtomicU64 = AtomicU64::new(1);

fn next_build_info_extras_version() -> u64 {
  NEXT_BUILD_INFO_EXTRAS_VERSION.fetch_add(1, Ordering::AcqRel)
}

pub(crate) fn has_worker_build_info_mutations() -> bool {
  NEXT_BUILD_INFO_EXTRAS_VERSION.load(Ordering::Acquire) > 1
}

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
    self
      .get_jsobject_with_version(env)
      .map(|(object, _)| object)
  }

  pub(crate) fn get_jsobject_with_version(self, env: &Env) -> napi::Result<(Object<'_>, u64)> {
    unsafe { build_info_to_jsobject(env, self) }
  }
}

fn own_enumerable_string_keys(object: &Object<'_>) -> napi::Result<Vec<String>> {
  let names = object.get_all_property_names(
    napi::KeyCollectionMode::OwnOnly,
    napi::KeyFilter::Enumerable,
    napi::KeyConversion::NumbersToStrings,
  )?;
  let names = Array::from_unknown(names.to_unknown())?;
  let mut keys = Vec::with_capacity(names.len() as usize);
  for index in 0..names.len() {
    if let Some(key) = names.get::<Unknown>(index)?
      && key.get_type()? == napi::ValueType::String
    {
      keys.push(String::from_unknown(key)?);
    }
  }
  Ok(keys)
}

pub(crate) fn sync_build_info_extras<'env>(
  env: &'env Env,
  module: &ModuleHandle,
  build_info: &mut Object<'env>,
) -> napi::Result<()> {
  let prev_version = module.build_info_extras_version();
  // Snapshot Rust extras before mutating JS properties so user setters cannot
  // re-enter while borrowing the compiler or module.
  let Some((extras, version)) = module
    .try_with_local_ref(|module| {
      let info = module.build_info();
      if info.extras_version == prev_version {
        return Ok(None);
      }
      // An empty snapshot still needs to clear stale properties on the JS object.
      Ok(Some((info.extras.clone(), info.extras_version)))
    })?
    .flatten()
  else {
    return Ok(());
  };

  // Optimistically advance the synced version so re-entrant getters/setters on
  // `buildInfo` do not recursively re-enter refresh; roll back on error so a
  // failed refresh is retried on the next access.
  module.set_build_info_extras_version(version);
  let result = apply_build_info_extras(env, module.compiler_id, build_info, &extras);
  if result.is_err() {
    module.set_build_info_extras_version(prev_version);
  }
  result
}

type EncodedExtras<'env> = Option<(
  Vec<JsString<'env>>,
  Vec<Either<JsString<'env>, BufferSlice<'env>>>,
)>;

fn collect_encoded_extras<'env>(
  env: &'env Env,
  extras: &Extras,
) -> napi::Result<EncodedExtras<'env>> {
  if extras.is_empty() {
    return Ok(None);
  }
  let mut keys = Vec::with_capacity(extras.len());
  let mut values = Vec::with_capacity(extras.len());
  for (key, value) in extras.iter() {
    if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) {
      continue;
    }
    if let Some(bytes) = value.as_buffer() {
      keys.push(env.create_string(key.as_str())?);
      values.push(Either::B(BufferSlice::copy_from(env, bytes)?));
    } else if let Some(json) = value.as_json() {
      keys.push(env.create_string(key.as_str())?);
      values.push(Either::A(env.create_string(json)?));
    }
  }
  if keys.is_empty() {
    Ok(None)
  } else {
    Ok(Some((keys, values)))
  }
}

fn apply_build_info_extras<'env>(
  env: &'env Env,
  compiler_id: CompilerId,
  build_info: &mut Object<'env>,
  extras: &Extras,
) -> napi::Result<()> {
  for key in own_enumerable_string_keys(build_info)? {
    if !KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) && !extras.contains_key(key.as_str()) {
      let js_key = env.create_string(&key)?;
      if !build_info.delete_property(js_key)? {
        return Err(napi::Error::from_reason(format!(
          "Cannot delete property '{key}' of buildInfo"
        )));
      }
    }
  }

  if let Some((keys, values)) = collect_encoded_extras(env, extras)? {
    crate::js_helpers::hydrate_build_info(env, compiler_id, *build_info, keys, values)?;
  }

  Ok(())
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
            .context()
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
            .missing()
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
            .build()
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

#[napi(
  ts_args_type = "buildInfo: KnownBuildInfo, keys?: Array<string>, jsonValues?: Array<string>, bufferValues?: Array<Buffer | undefined>"
)]
pub fn build_info_commit_extras(
  env: &Env,
  build_info: Object<'_>,
  keys: Option<Vec<String>>,
  json_values: Option<Vec<String>>,
  buffer_values: Option<Vec<Option<BufferSlice<'_>>>>,
) -> napi::Result<()> {
  unsafe { <&KnownBuildInfo>::validate(env.raw(), build_info.raw())? };

  let mut next_extras = Extras::default();
  match (keys, json_values) {
    (Some(keys), Some(jsons)) => {
      if keys.len() != jsons.len() {
        return Err(napi::Error::from_reason(
          "buildInfoCommitExtras: keys and jsonValues length mismatch".to_string(),
        ));
      }
      if let Some(ref buffers) = buffer_values
        && buffers.len() != keys.len()
      {
        return Err(napi::Error::from_reason(
          "buildInfoCommitExtras: keys and bufferValues length mismatch".to_string(),
        ));
      }
      if !keys.is_empty() {
        next_extras.reserve(keys.len());
        let mut buffers_iter = buffer_values.into_iter().flatten();
        for (key, json) in keys.into_iter().zip(jsons) {
          let buffer = buffers_iter.next().flatten();
          if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) {
            continue;
          }
          if json.is_empty() && buffer.is_none() {
            continue;
          }
          next_extras.insert(
            key,
            SerializedJsValue::new(
              json.into_boxed_str(),
              buffer.map(|b| Box::<[u8]>::from(&*b)),
            ),
          );
        }
        if next_extras.is_empty() {
          next_extras.clear();
        }
      }
    }
    (None, None) => {
      if buffer_values.is_some() {
        return Err(napi::Error::from_reason(
          "buildInfoCommitExtras: bufferValues requires keys and jsonValues".to_string(),
        ));
      }
    }
    _ => {
      return Err(napi::Error::from_reason(
        "buildInfoCommitExtras: keys and jsonValues must both be provided".to_string(),
      ));
    }
  }

  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let this: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(env.raw(), build_info.raw())? };
  let is_worker = this.worker;
  this.with_mut(|module| {
    let build_info = module.build_result_mut().build_info_mut();
    if is_worker {
      if build_info.extras == next_extras {
        return Ok(());
      }
      build_info.extras = next_extras;
      build_info.extras_version = next_build_info_extras_version();
    } else if !build_info.extras.is_empty() || !next_extras.is_empty() {
      build_info.extras = next_extras;
    }
    Ok(())
  })
}

unsafe fn build_info_to_jsobject<'env>(
  env_wrapper: &'env Env,
  val: BuildInfo<'_>,
) -> napi::Result<(Object<'env>, u64)> {
  let env = env_wrapper.raw();
  unsafe {
    let known = KnownBuildInfo::new(val.module);
    let napi_val = ToNapiValue::to_napi_value(env, known)?;
    let mut object = Object::from_raw(env, napi_val);

    define_shared_properties::<KnownBuildInfo>(env_wrapper, object, || {
      let mut properties = Vec::with_capacity(5);
      create_known_private_properties(env_wrapper, &mut properties)?;
      Ok(properties)
    })?;

    let (extras_version, encoded_extras) = val.module.with_local_ref(|module| {
      let build_info = module.build_info();
      let encoded = collect_encoded_extras(env_wrapper, &build_info.extras)?;
      Ok((build_info.extras_version, encoded))
    })?;

    if val.module.is_worker() {
      // Install the worker-scoped Assets wrapper before exposing buildInfo so
      // worker reads avoid the shared BindingCell reflector and still work
      // if JS freezes or seals buildInfo.
      let assets = Assets::new_worker(Rc::downgrade(val.module), val.module.identifier);
      let raw_assets = ToNapiValue::to_napi_value(env, assets)?;
      object.define_properties(&[Property::new()
        .with_name(
          env_wrapper,
          env_wrapper.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?,
        )?
        .with_value(&Object::from_raw(env, raw_assets))
        .with_property_attributes(PropertyAttributes::Configurable)])?;
    }

    if let Some((keys, values)) = encoded_extras {
      crate::js_helpers::hydrate_build_info(
        env_wrapper,
        val.module.compiler_id,
        object,
        keys,
        values,
      )?;
    }

    Ok((object, extras_version))
  }
}

impl ToNapiValue for BuildInfo<'_> {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    unsafe {
      let env_wrapper = Env::from_raw(env);
      build_info_to_jsobject(&env_wrapper, val).map(|(object, _)| object.raw())
    }
  }
}
