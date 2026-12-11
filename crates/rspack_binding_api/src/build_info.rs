use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::LazyLock,
};

use napi::{
  Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, FromNapiMutRef, FromNapiValue, JsObjectValue, Object, ToNapiValue, ValidateNapiValue,
  },
};
use rspack_core::{CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, WeakBindingCell};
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

#[napi]
pub struct KnownBuildInfo {
  module: Weak<ModuleHandle>,
  compiler_id: CompilerId,
  identifier: ModuleIdentifier,
}

impl KnownBuildInfo {
  fn new(module: &Rc<ModuleHandle>) -> Self {
    Self {
      module: Rc::downgrade(module),
      compiler_id: module.compiler_id,
      identifier: module.identifier,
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
}

fn create_known_private_properties(env: &Env, properties: &mut Vec<Property>) -> napi::Result<()> {
  properties.push(
    Property::new()
      .with_name(env, env.symbol_for(symbols::BUILD_INFO_ASSETS_SYMBOL)?)?
      .with_getter_closure(|env, this| {
        // Native references do not escape this synchronous getter.
        let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
        let wrapped_value = unsafe { KnownBuildInfo::from_napi_mut_ref(env.raw(), this.raw())? };
        wrapped_value.with_ref(|module| Ok(module.build_info().assets.reflector()))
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

fn push_extras_properties(
  raw_env: napi::sys::napi_env,
  extras: &rspack_core::BuildInfoExtras,
  properties: &mut Vec<Property>,
) -> napi::Result<()> {
  properties.reserve(extras.len());
  for (key, value) in extras {
    let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, value)? };
    properties.push(
      Property::new()
        .with_utf8_name(key)?
        .with_value(&unsafe { Object::from_raw(raw_env, napi_val) }),
    );
  }
  Ok(())
}

type ExtrasSyncUpdate = (Vec<String>, u32, Vec<String>);

fn sync_extras_to_jsobject_inner(
  env: &Env,
  object: &mut Object<'_>,
  handle: &ModuleHandle,
  with_extras: impl FnOnce(
    &mut dyn FnMut(&rspack_core::BuildInfoExtras) -> napi::Result<Option<ExtrasSyncUpdate>>,
  ) -> napi::Result<Option<ExtrasSyncUpdate>>,
) -> napi::Result<()> {
  let raw_env = env.raw();
  let plan = BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
    let mut properties = ref_cell.borrow_mut();
    properties.clear();

    let mut compute = |extras: &rspack_core::BuildInfoExtras| {
      let Some(stale_keys) = handle.stale_extra_keys(extras) else {
        return Ok(None);
      };
      push_extras_properties(raw_env, extras, &mut properties)?;
      Ok(Some((
        stale_keys,
        extras.version(),
        extras.keys().cloned().collect::<Vec<_>>(),
      )))
    };

    let plan = with_extras(&mut compute)?;
    if plan.is_some() && !properties.is_empty() {
      object.define_properties(&properties)?;
    }
    Ok::<_, napi::Error>(plan)
  })?;

  let Some((stale_keys, synced_version, synced_keys)) = plan else {
    return Ok(());
  };

  for key in &stale_keys {
    if object.has_own_property(key)? {
      object.delete_named_property(key)?;
    }
  }

  handle.update_synced_extras(synced_version, synced_keys);
  Ok(())
}

pub(crate) fn sync_extras_to_jsobject_if_needed(
  env: &Env,
  object: &mut Object<'_>,
  module: &ModuleHandle,
) -> napi::Result<()> {
  sync_extras_to_jsobject_inner(env, object, module, |compute| {
    match module.with_local_ref(|module| compute(&module.build_info().extras)) {
      Ok(plan) => Ok(plan),
      Err(_) => Ok(None),
    }
  })
}

pub(crate) fn sync_extras_to_jsobject_from_extras(
  env: &Env,
  object: &mut Object<'_>,
  module: &ModuleHandle,
  extras: &rspack_core::BuildInfoExtras,
) -> napi::Result<()> {
  sync_extras_to_jsobject_inner(env, object, module, |compute| compute(extras))
}

thread_local! {
  static BUILD_INFO_PROPERTIES_BUFFER: RefCell<Vec<Property>> = const { RefCell::new(Vec::new()) };
}

impl BuildInfo<'_> {
  pub(crate) fn into_jsobject<'env>(
    self,
    env: &'env Env,
  ) -> napi::Result<(Object<'env>, u32, Vec<String>)> {
    unsafe {
      let raw_env = env.raw();
      let known = KnownBuildInfo::new(self.module);
      let napi_val = ToNapiValue::to_napi_value(raw_env, known)?;
      let mut object = Object::from_raw(raw_env, napi_val);

      let (synced_version, synced_keys) = BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
        let mut properties = ref_cell.borrow_mut();
        properties.clear();
        define_shared_properties::<KnownBuildInfo>(env, object, || {
          let mut properties = Vec::with_capacity(6);
          create_known_private_properties(env, &mut properties)?;

          let commit_custom_fields_fn: napi::bindgen_prelude::Function<'_, (), ()> = env
            .create_function_from_closure("commitCustomFieldsToRust", |ctx| {
              let object = ctx.this::<Object>()?;
              let env = ctx.env;
              <&KnownBuildInfo>::validate(env.raw(), object.raw())?;
              // Reading custom properties can invoke user getters that re-enter
              // BuildInfo or the module cache. Finish that work before borrowing either.
              let mut extras = serde_json::Map::new();
              let names = Array::from_unknown(object.get_property_names()?.to_unknown())?;
              for index in 0..names.len() {
                if let Some(name) = names.get::<String>(index)?
                  && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
                {
                  let value = object.get_named_property::<Unknown>(&name)?;
                  if let Some(json_value) = unknown_to_json_value(value)? {
                    extras.insert(name, json_value);
                  }
                }
              }

              let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
              let this: &mut KnownBuildInfo =
                FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
              let updated = this.with_mut(|module| {
                let build_info = module.build_result_mut().build_info_mut();
                if build_info.extras.replace(extras) {
                  Ok(Some((
                    build_info.extras.version(),
                    build_info.extras.keys().cloned().collect::<Vec<_>>(),
                  )))
                } else {
                  Ok(None)
                }
              })?;
              if let Some((version, keys)) = updated
                && let Some(module) = this.module.upgrade()
              {
                module.update_synced_extras(version, keys);
              }
              Ok(())
            })?;

          properties.push(
            Property::new()
              .with_name(env, env.symbol_for(symbols::COMMIT_CUSTOM_FIELDS_SYMBOL)?)?
              .with_value(&commit_custom_fields_fn)
              .with_property_attributes(PropertyAttributes::Configurable),
          );
          Ok(properties)
        })?;

        let state = self.module.with_local_ref(|module| {
          let extras = &module.build_info().extras;
          push_extras_properties(raw_env, extras, &mut properties)?;
          Ok((extras.version(), extras.keys().cloned().collect::<Vec<_>>()))
        })?;
        if !properties.is_empty() {
          object.define_properties(&properties)?;
        }
        Ok::<_, napi::Error>(state)
      })?;

      Ok((object, synced_version, synced_keys))
    }
  }
}
