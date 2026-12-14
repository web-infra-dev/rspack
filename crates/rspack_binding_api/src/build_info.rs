use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::LazyLock,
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
use rustc_hash::FxHashSet;

use crate::{
  module::ModuleHandle, module_bridge, shared_properties::define_shared_properties, symbols,
};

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
    let raw_env = env.raw();
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, self)? };
    Ok(Object::from_raw(raw_env, napi_val))
  }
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

pub(crate) fn refresh_build_info_extras(
  env: &Env,
  module: &ModuleHandle,
  build_info: &mut Object<'_>,
) -> napi::Result<()> {
  // Snapshot Rust extras before mutating JS properties so user setters cannot
  // re-enter while borrowing the compiler or module.
  let extras = module.with_local_ref(|module| Ok(module.build_info().extras.clone()))?;
  let undefined_keys =
    module_bridge::get_build_info_undefined_keys(module.compiler_id, &module.identifier);
  let undefined_key_set: FxHashSet<&str> = undefined_keys.iter().map(String::as_str).collect();

  for key in Object::keys(build_info)? {
    if !KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str())
      && !extras.contains_key(&key)
      && !undefined_key_set.contains(key.as_str())
    {
      let js_key = env.create_string(&key)?;
      if !build_info.delete_property(js_key)? {
        return Err(napi::Error::from_reason(format!(
          "Cannot delete property '{key}' of buildInfo"
        )));
      }
    }
  }

  if !extras.is_empty() || !undefined_keys.is_empty() {
    // `napi_set_property` uses non-strict `[[Set]]` and returns `napi_ok` even when
    // assigning to a read-only or non-extensible property fails. Use `Reflect.set`
    // so failed updates return an error and keep the stale flag for retry.
    let reflect: Object = env.get_global()?.get_named_property("Reflect")?;
    let reflect_set: Function<FnArgs<(Object, JsString, Unknown)>, bool> =
      reflect.get_named_property("set")?;
    for (key, value) in &extras {
      if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) {
        continue;
      }
      let js_key = env.create_string(key)?;
      let napi_val = unsafe { ToNapiValue::to_napi_value(env.raw(), value)? };
      let js_val = unsafe { Unknown::from_raw_unchecked(env.raw(), napi_val) };
      if !reflect_set.call((*build_info, js_key, js_val).into())? {
        return Err(napi::Error::from_reason(format!(
          "Cannot set property '{key}' of buildInfo"
        )));
      }
    }
    if !undefined_keys.is_empty() {
      let raw_undefined = unsafe { ToNapiValue::to_napi_value(env.raw(), ())? };
      for key in &undefined_keys {
        if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) || extras.contains_key(key) {
          continue;
        }
        let js_key = env.create_string(key)?;
        let js_val = unsafe { Unknown::from_raw_unchecked(env.raw(), raw_undefined) };
        if !reflect_set.call((*build_info, js_key, js_val).into())? {
          return Err(napi::Error::from_reason(format!(
            "Cannot set property '{key}' of buildInfo"
          )));
        }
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

      BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
        let mut properties = ref_cell.borrow_mut();
        properties.clear();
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
              let mut extras = serde_json::Map::new();
              let mut undefined_keys = Vec::new();
              let names = Array::from_unknown(object.get_property_names()?.to_unknown())?;
              for index in 0..names.len() {
                if let Some(name) = names.get::<String>(index)?
                  && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
                {
                  let value = object.get_named_property::<Unknown>(&name)?;
                  if value.get_type()? == napi::ValueType::Undefined {
                    undefined_keys.push(name);
                  } else if let Some(json_value) = unknown_to_json_value(value)? {
                    extras.insert(name, json_value);
                  }
                }
              }

              let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
              let this: &mut KnownBuildInfo =
                FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
              let is_worker = this.worker;
              let compiler_id = this.compiler_id;
              let identifier = this.identifier;
              this.with_mut(|module| {
                let target = &mut module.build_result_mut().build_info_mut().extras;
                if is_worker {
                  let extras_changed = !json_map_eq_ordered(target, &extras);
                  let undefined_changed = module_bridge::set_build_info_undefined_keys(
                    compiler_id,
                    identifier,
                    undefined_keys,
                  );
                  if extras_changed {
                    *target = extras;
                  }
                  if extras_changed || undefined_changed {
                    module_bridge::mark_build_info_stale(compiler_id, identifier);
                  }
                } else {
                  if !target.is_empty() || !extras.is_empty() {
                    *target = extras;
                  }
                  module_bridge::set_build_info_undefined_keys(
                    compiler_id,
                    identifier,
                    undefined_keys,
                  );
                }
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

        let undefined_keys = module_bridge::get_build_info_undefined_keys(
          val.module.compiler_id,
          &val.module.identifier,
        );
        val.module.with_local_ref(|module| {
          let extras = &module.build_info().extras;
          properties
            .reserve(extras.len() + undefined_keys.len() + usize::from(val.module.is_worker()));
          for (key, value) in extras {
            let napi_val = ToNapiValue::to_napi_value(env, value)?;
            properties.push(
              Property::new()
                .with_utf8_name(key)?
                .with_value(&Object::from_raw(env, napi_val)),
            );
          }
          if !undefined_keys.is_empty() {
            let raw_undefined = ToNapiValue::to_napi_value(env, ())?;
            let undefined = Unknown::from_raw_unchecked(env, raw_undefined);
            for key in &undefined_keys {
              if KNOWN_BUILD_INFO_FIELD_NAMES.contains(key.as_str()) || extras.contains_key(key) {
                continue;
              }
              properties.push(
                Property::new()
                  .with_name(&env_wrapper, env_wrapper.create_string(key)?)?
                  .with_value(&undefined),
              );
            }
          }
          Ok(())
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
                &env_wrapper,
                env_wrapper.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?,
              )?
              .with_value(&Object::from_raw(env, raw_assets))
              .with_property_attributes(PropertyAttributes::Configurable),
          );
        }
        object.define_properties(&properties)
      })?;

      Ok(napi_val)
    }
  }
}
