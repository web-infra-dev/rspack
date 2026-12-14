use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::{
    LazyLock,
    atomic::{AtomicU64, Ordering},
  },
};

use napi::{
  Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, FnArgs, FromNapiMutRef, FromNapiValue, Function, JsObjectValue, Object, ToNapiValue,
    ValidateNapiValue,
  },
};
use rspack_core::{CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, WeakBindingCell};
use rspack_napi::unknown_to_json_value;
use rspack_util::fx_hash::FxIndexMap;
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

fn build_info_extras_eq_ordered(
  a: &FxIndexMap<String, Option<serde_json::Value>>,
  b: &FxIndexMap<String, Option<serde_json::Value>>,
) -> bool {
  a.len() == b.len()
    && a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| {
      ka == kb
        && match (va, vb) {
          (Some(va), Some(vb)) => json_value_eq_ordered(va, vb),
          (None, None) => true,
          _ => false,
        }
    })
}

fn json_map_eq_ordered(
  a: &serde_json::Map<String, serde_json::Value>,
  b: &serde_json::Map<String, serde_json::Value>,
) -> bool {
  a.len() == b.len()
    && a
      .iter()
      .zip(b.iter())
      .all(|((ka, va), (kb, vb))| ka == kb && json_value_eq_ordered(va, vb))
}

fn json_value_eq_ordered(a: &serde_json::Value, b: &serde_json::Value) -> bool {
  match (a, b) {
    (serde_json::Value::Object(a), serde_json::Value::Object(b)) => json_map_eq_ordered(a, b),
    (serde_json::Value::Array(a), serde_json::Value::Array(b)) => {
      a.len() == b.len()
        && a
          .iter()
          .zip(b.iter())
          .all(|(va, vb)| json_value_eq_ordered(va, vb))
    }
    _ => a == b,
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

pub(crate) fn sync_build_info_extras(
  env: &Env,
  module: &ModuleHandle,
  build_info: &mut Object<'_>,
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
  let result = apply_build_info_extras(env, build_info, &extras);
  if result.is_err() {
    module.set_build_info_extras_version(prev_version);
  }
  result
}

fn apply_build_info_extras(
  env: &Env,
  build_info: &mut Object<'_>,
  extras: &FxIndexMap<String, Option<serde_json::Value>>,
) -> napi::Result<()> {
  for key in own_enumerable_string_keys(build_info)? {
    if !KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) && !extras.contains_key(&key) {
      let js_key = env.create_string(&key)?;
      if !build_info.delete_property(js_key)? {
        return Err(napi::Error::from_reason(format!(
          "Cannot delete property '{key}' of buildInfo"
        )));
      }
    }
  }

  if !extras.is_empty() {
    // `napi_set_property` uses non-strict `[[Set]]` and returns `napi_ok` even when
    // assigning to a read-only or non-extensible property fails. Use `Reflect.set`
    // so failed updates return an error and keep the previous version for retry.
    let reflect: Object = env.get_global()?.get_named_property("Reflect")?;
    let reflect_set: Function<FnArgs<(Object, JsString, Unknown)>, bool> =
      reflect.get_named_property("set")?;
    for (key, value) in extras {
      if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) {
        continue;
      }
      let js_key = env.create_string(key)?;
      let napi_val = match value {
        Some(value) => unsafe { ToNapiValue::to_napi_value(env.raw(), value)? },
        None => unsafe { ToNapiValue::to_napi_value(env.raw(), ())? },
      };
      let js_val = unsafe { Unknown::from_raw_unchecked(env.raw(), napi_val) };
      if !reflect_set.call((*build_info, js_key, js_val).into())? {
        return Err(napi::Error::from_reason(format!(
          "Cannot set property '{key}' of buildInfo"
        )));
      }
    }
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

thread_local! {
  static BUILD_INFO_PROPERTIES_BUFFER: RefCell<Vec<Property>> = const { RefCell::new(Vec::new()) };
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

    let extras_version = BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| -> napi::Result<u64> {
      let mut properties = ref_cell.borrow_mut();
      properties.clear();
      define_shared_properties::<KnownBuildInfo>(env_wrapper, object, || {
        let mut properties = Vec::with_capacity(6);
        create_known_private_properties(env_wrapper, &mut properties)?;

        let commit_custom_fields_fn: napi::bindgen_prelude::Function<'_, (), ()> = env_wrapper
          .create_function_from_closure("commitCustomFieldsToRust", |ctx| {
            let object = ctx.this::<Object>()?;
            let env = ctx.env;
            <&KnownBuildInfo>::validate(env.raw(), object.raw())?;
            // Reading custom properties can invoke user getters that re-enter
            // BuildInfo or the module cache. Finish that work before borrowing either.
            let mut extras = FxIndexMap::default();
            for name in own_enumerable_string_keys(&object)? {
              if !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str()) {
                let js_key = env.create_string(&name)?;
                let value = object.get_property::<JsString, Unknown>(js_key)?;
                if value.get_type()? == napi::ValueType::Undefined {
                  extras.insert(name, None);
                } else if let Some(json_value) = unknown_to_json_value(value)? {
                  extras.insert(name, Some(json_value));
                }
              }
            }

            let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
            let this: &mut KnownBuildInfo =
              FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
            let is_worker = this.worker;
            this.with_mut(|module| {
              let build_info = module.build_result_mut().build_info_mut();
              let target = &mut build_info.extras;
              if is_worker {
                if !build_info_extras_eq_ordered(target, &extras) {
                  *target = extras;
                  build_info.extras_version = next_build_info_extras_version();
                }
              } else if !target.is_empty() || !extras.is_empty() {
                *target = extras;
              }
              Ok(())
            })
          })?;

        properties.push(
          Property::new()
            .with_name(
              env_wrapper,
              env_wrapper.symbol_for(symbols::COMMIT_CUSTOM_FIELDS_SYMBOL)?,
            )?
            .with_value(&commit_custom_fields_fn)
            .with_property_attributes(PropertyAttributes::Configurable),
        );
        Ok(properties)
      })?;

      let extras_version = val.module.with_local_ref(|module| {
        let build_info = module.build_info();
        let extras = &build_info.extras;
        properties.reserve(extras.len() + usize::from(val.module.is_worker()));
        for (key, value) in extras {
          if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) {
            continue;
          }
          let napi_val = match value {
            Some(value) => ToNapiValue::to_napi_value(env, value)?,
            None => ToNapiValue::to_napi_value(env, ())?,
          };
          let js_val = Unknown::from_raw_unchecked(env, napi_val);
          properties.push(
            Property::new()
              .with_name(env_wrapper, env_wrapper.create_string(key)?)?
              .with_value(&js_val),
          );
        }
        Ok(build_info.extras_version)
      })?;
      if val.module.is_worker() {
        // Install the worker-scoped Assets wrapper before exposing buildInfo so
        // worker reads avoid the shared BindingCell reflector and still work
        // if JS freezes or seals buildInfo.
        let assets = Assets::new_worker(Rc::downgrade(val.module), val.module.identifier);
        let raw_assets = ToNapiValue::to_napi_value(env, assets)?;
        properties.push(
          Property::new()
            .with_name(
              env_wrapper,
              env_wrapper.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?,
            )?
            .with_value(&Object::from_raw(env, raw_assets))
            .with_property_attributes(PropertyAttributes::Configurable),
        );
      }
      object.define_properties(&properties)?;
      Ok(extras_version)
    })?;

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
