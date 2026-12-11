use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::LazyLock,
};

use napi::{
  Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, FromNapiMutRef, FromNapiRef, FromNapiValue, JsObjectValue, Object, ToNapiValue,
    ValidateNapiValue,
  },
};
use rspack_core::{CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, WeakBindingCell};
use rspack_intern::{Atom, AtomMap};
use rspack_napi::unknown_to_json_value;
use rustc_hash::FxHashSet;

use crate::{module::ModuleHandle, shared_properties::define_shared_properties, symbols};

// Record<string, Source>
#[napi]
pub struct Assets {
  i: WeakBindingCell<FreezeLock<CompilationAssets>>,
}

impl Assets {
  pub fn new(i: WeakBindingCell<FreezeLock<CompilationAssets>>) -> Self {
    Self { i }
  }

  fn with_ref<T>(&self, f: impl FnOnce(&CompilationAssets) -> napi::Result<T>) -> napi::Result<T> {
    match self.i.upgrade() {
      Some(reference) => {
        let assets = reference.as_ref().read();
        f(&assets)
      }
      None => Err(napi::Error::from_reason(
        "Unable to access assets. The assets has been dropped by Rust.".to_string(),
      )),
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

fn extract_extras_from_jsobject(object: &Object<'_>) -> napi::Result<AtomMap<serde_json::Value>> {
  let mut extras = AtomMap::default();
  let names = Array::from_unknown(object.get_property_names()?.to_unknown())?;
  for index in 0..names.len() {
    if let Some(name) = names.get::<String>(index)?
      && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
    {
      let value = object.get_named_property::<Unknown>(&name)?;
      if let Some(json_value) = unknown_to_json_value(value)? {
        extras.insert(Atom::from(name), json_value);
      }
    }
  }
  Ok(extras)
}

#[napi]
pub struct KnownBuildInfo {
  module: Weak<ModuleHandle>,
  compiler_id: CompilerId,
  identifier: ModuleIdentifier,
  worker: bool,
  synced_extras_version: u32,
  synced_extras: AtomMap<u32>,
}

impl KnownBuildInfo {
  fn new(module: &Rc<ModuleHandle>) -> Self {
    Self {
      module: Rc::downgrade(module),
      compiler_id: module.compiler_id,
      identifier: module.identifier,
      worker: module.is_worker(),
      synced_extras_version: 0,
      synced_extras: AtomMap::default(),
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
        "Unable to access module with id = {} now. The module is no longer available in this worker.",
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
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        if wrapped_value.worker {
          let assets = wrapped_value
            .with_ref(|module| Ok(Assets::new(module.build_info().assets.downgrade())))?;
          return unsafe { ToNapiValue::to_napi_value(env.raw(), assets) };
        }
        let reflector =
          wrapped_value.with_ref(|module| Ok(module.build_info().assets.reflector()))?;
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

fn push_extra_property(
  raw_env: napi::sys::napi_env,
  key: &Atom,
  value: &serde_json::Value,
  properties: &mut Vec<Property>,
) -> napi::Result<()> {
  let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, value)? };
  properties.push(
    Property::new()
      .with_utf8_name(key.as_str())?
      .with_value(&unsafe { Object::from_raw(raw_env, napi_val) })
      .with_property_attributes(
        PropertyAttributes::Writable
          | PropertyAttributes::Enumerable
          | PropertyAttributes::Configurable,
      ),
  );
  Ok(())
}

pub(crate) fn sync_extras_to_jsobject_if_needed(
  env: &Env,
  object: &mut Object<'_>,
  module: &ModuleHandle,
) -> napi::Result<()> {
  if module.is_worker() {
    return Ok(());
  }
  let raw_env = env.raw();
  let synced_version = {
    let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
    let known: &KnownBuildInfo = unsafe { FromNapiRef::from_napi_ref(raw_env, object.raw())? };
    known.synced_extras_version
  };
  let Ok(current_version) =
    module.with_local_ref(|module| Ok(module.build_info().extras.version()))
  else {
    return Ok(());
  };
  if synced_version == current_version {
    return Ok(());
  }

  let stale_keys = {
    let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
    let known: &KnownBuildInfo = unsafe { FromNapiRef::from_napi_ref(raw_env, object.raw())? };
    module.with_local_ref(|module| {
      let extras = &module.build_info().extras;
      Ok(
        known
          .synced_extras
          .keys()
          .filter(|key| !extras.contains_key(*key))
          .cloned()
          .collect::<Vec<_>>(),
      )
    })?
  };

  for key in &stale_keys {
    let key_str = key.as_str();
    if !KNOWN_BUILD_INFO_FIELD_NAMES.contains(key_str) && object.has_own_property(key_str)? {
      object.delete_named_property(key_str)?;
    }
  }

  let (synced_version, synced_extras) = BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
    let mut properties = ref_cell.borrow_mut();
    properties.clear();
    let state = {
      let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
      let known: &KnownBuildInfo = unsafe { FromNapiRef::from_napi_ref(raw_env, object.raw())? };
      module.with_local_ref(|module| {
        let extras = &module.build_info().extras;
        for (key, value, entry_version) in extras.iter_with_version() {
          if known.synced_extras.get(key) != Some(&entry_version) {
            push_extra_property(raw_env, key, value, &mut properties)?;
          }
        }
        Ok((extras.version(), extras.snapshot_versions()))
      })?
    };
    if !properties.is_empty() {
      object.define_properties(&properties)?;
    }
    Ok::<_, napi::Error>(state)
  })?;

  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let known: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(raw_env, object.raw())? };
  known.synced_extras_version = synced_version;
  known.synced_extras = synced_extras;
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

      let synced_state = BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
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
              let is_stale_main = {
                let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
                let this: &KnownBuildInfo = FromNapiRef::from_napi_ref(env.raw(), object.raw())?;
                !this.worker
                  && this
                    .with_ref(|module| {
                      Ok(this.synced_extras_version != module.build_info().extras.version())
                    })
                    .unwrap_or(false)
              };
              if is_stale_main {
                return Ok(());
              }
              // Reading custom properties can invoke user getters that re-enter
              // BuildInfo or the module cache. Finish that work before borrowing either.
              let extras = extract_extras_from_jsobject(&object)?;

              let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
              let this: &mut KnownBuildInfo =
                FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
              let updated = this.with_mut(|module| {
                let build_info = module.build_result_mut().build_info_mut();
                if build_info.extras.replace(extras) && !this.worker {
                  Ok(Some((
                    build_info.extras.version(),
                    build_info.extras.snapshot_versions(),
                  )))
                } else {
                  Ok(None)
                }
              })?;
              if let Some((version, synced_extras)) = updated {
                this.synced_extras_version = version;
                this.synced_extras = synced_extras;
              }
              Ok(())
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

        let state = val.module.with_local_ref(|module| {
          let extras = &module.build_info().extras;
          properties.reserve(extras.len());
          for (key, value) in extras.iter() {
            push_extra_property(env, key, value, &mut properties)?;
          }
          Ok((!val.module.is_worker()).then(|| (extras.version(), extras.snapshot_versions())))
        })?;
        if !properties.is_empty() {
          object.define_properties(&properties)?;
        }
        Ok::<_, napi::Error>(state)
      })?;

      if let Some((synced_version, synced_extras)) = synced_state {
        let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
        let known: &mut KnownBuildInfo = FromNapiMutRef::from_napi_mut_ref(env, object.raw())?;
        known.synced_extras_version = synced_version;
        known.synced_extras = synced_extras;
      }

      Ok(napi_val)
    }
  }
}
