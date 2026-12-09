use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::{
    LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
  },
};

use napi::{
  Env, JsString, JsValue, Property, PropertyAttributes, Unknown,
  bindgen_prelude::{
    Array, FromNapiMutRef, FromNapiRef, FromNapiValue, JsObjectValue, Object, ToNapiValue,
    ValidateNapiValue,
  },
};
use rspack_collections::IdentifierSet;
use rspack_core::{CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, WeakBindingCell};
use rspack_napi::unknown_to_json_value;
use rustc_hash::{FxHashMap, FxHashSet};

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

static WORKER_MODIFIED_BUILD_INFO: LazyLock<Mutex<FxHashMap<CompilerId, IdentifierSet>>> =
  LazyLock::new(Default::default);
static WORKER_MODIFIED_BUILD_INFO_COUNT: AtomicUsize = AtomicUsize::new(0);

fn has_worker_modified_build_info() -> bool {
  WORKER_MODIFIED_BUILD_INFO_COUNT.load(Ordering::Acquire) != 0
}

fn mark_worker_modified_build_info(compiler_id: CompilerId, identifier: ModuleIdentifier) {
  let mut guard = WORKER_MODIFIED_BUILD_INFO
    .lock()
    .expect("should lock WORKER_MODIFIED_BUILD_INFO");
  if guard.entry(compiler_id).or_default().insert(identifier) {
    WORKER_MODIFIED_BUILD_INFO_COUNT.fetch_add(1, Ordering::Release);
  }
}

pub(crate) fn is_worker_modified_build_info(
  compiler_id: CompilerId,
  identifier: &ModuleIdentifier,
) -> bool {
  if !has_worker_modified_build_info() {
    return false;
  }
  let guard = WORKER_MODIFIED_BUILD_INFO
    .lock()
    .expect("should lock WORKER_MODIFIED_BUILD_INFO");
  guard
    .get(&compiler_id)
    .is_some_and(|modules| modules.contains(identifier))
}

pub(crate) fn take_worker_modified_build_info(
  compiler_id: CompilerId,
  identifier: &ModuleIdentifier,
) -> bool {
  if !has_worker_modified_build_info() {
    return false;
  }
  let mut guard = WORKER_MODIFIED_BUILD_INFO
    .lock()
    .expect("should lock WORKER_MODIFIED_BUILD_INFO");
  let removed = if let Some(modules) = guard.get_mut(&compiler_id) {
    let removed = modules.remove(identifier);
    if modules.is_empty() {
      guard.remove(&compiler_id);
    }
    removed
  } else {
    false
  };
  if removed {
    WORKER_MODIFIED_BUILD_INFO_COUNT.fetch_sub(1, Ordering::AcqRel);
  }
  removed
}

pub(crate) fn cleanup_worker_modified_build_info_by_compiler(compiler_id: &CompilerId) {
  if !has_worker_modified_build_info() {
    return;
  }
  let mut guard = WORKER_MODIFIED_BUILD_INFO
    .lock()
    .expect("should lock WORKER_MODIFIED_BUILD_INFO");
  if let Some(modules) = guard.remove(compiler_id) {
    WORKER_MODIFIED_BUILD_INFO_COUNT.fetch_sub(modules.len(), Ordering::AcqRel);
  }
}

pub(crate) fn cleanup_worker_modified_build_info_by_modules(
  compiler_id: &CompilerId,
  identifiers: &[ModuleIdentifier],
) {
  if !has_worker_modified_build_info() || identifiers.is_empty() {
    return;
  }
  let mut guard = WORKER_MODIFIED_BUILD_INFO
    .lock()
    .expect("should lock WORKER_MODIFIED_BUILD_INFO");
  let Some(modules) = guard.get_mut(compiler_id) else {
    return;
  };
  let mut removed = 0;
  for identifier in identifiers {
    if modules.remove(identifier) {
      removed += 1;
    }
  }
  if modules.is_empty() {
    guard.remove(compiler_id);
  }
  if removed > 0 {
    WORKER_MODIFIED_BUILD_INFO_COUNT.fetch_sub(removed, Ordering::AcqRel);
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

fn extract_extras_from_jsobject(
  object: &Object<'_>,
) -> napi::Result<serde_json::Map<String, serde_json::Value>> {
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
  Ok(extras)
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

fn push_extras_properties(
  raw_env: napi::sys::napi_env,
  module: &ModuleHandle,
  properties: &mut Vec<Property>,
) -> napi::Result<()> {
  module.with_local_ref(|module| {
    let extras = &module.build_info().extras;
    properties.reserve(extras.len());
    for (key, value) in extras {
      let napi_val = unsafe { ToNapiValue::to_napi_value(raw_env, value)? };
      properties.push(
        Property::new()
          .with_utf8_name(key)?
          .with_value(&unsafe { Object::from_raw(raw_env, napi_val) })
          .with_property_attributes(
            PropertyAttributes::Writable
              | PropertyAttributes::Enumerable
              | PropertyAttributes::Configurable,
          ),
      );
    }
    Ok(())
  })
}

pub(crate) fn sync_extras_to_jsobject(
  env: &Env,
  object: &mut Object<'_>,
  module: &ModuleHandle,
) -> napi::Result<()> {
  let names = Array::from_unknown(object.get_property_names()?.to_unknown())?;
  for index in 0..names.len() {
    if let Some(name) = names.get::<String>(index)?
      && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
      && object.has_own_property(&name)?
    {
      object.delete_named_property(&name)?;
    }
  }

  let raw_env = env.raw();
  BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
    let mut properties = ref_cell.borrow_mut();
    properties.clear();
    push_extras_properties(raw_env, module, &mut properties)?;
    if !properties.is_empty() {
      object.define_properties(&properties)
    } else {
      Ok(())
    }
  })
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
              let (worker, compiler_id, identifier) = {
                let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
                let this: &KnownBuildInfo = FromNapiRef::from_napi_ref(env.raw(), object.raw())?;
                (this.worker, this.compiler_id, this.identifier)
              };
              if !worker && is_worker_modified_build_info(compiler_id, &identifier) {
                return Ok(());
              }
              // Reading custom properties can invoke user getters that re-enter
              // BuildInfo or the module cache. Finish that work before borrowing either.
              let extras = extract_extras_from_jsobject(&object)?;

              let _borrow_scope = napi::bindgen_prelude::NativeBorrowScope::new();
              let this: &mut KnownBuildInfo =
                FromNapiMutRef::from_napi_mut_ref(env.raw(), object.raw())?;
              this.with_mut(|module| {
                let build_info = module.build_result_mut().build_info_mut();
                if this.worker {
                  if build_info.extras != extras {
                    build_info.extras = extras;
                    mark_worker_modified_build_info(this.compiler_id, this.identifier);
                  }
                } else {
                  build_info.extras = extras;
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

        push_extras_properties(env, val.module, &mut properties)?;
        if !properties.is_empty() {
          object.define_properties(&properties)
        } else {
          Ok(())
        }
      })?;

      Ok(napi_val)
    }
  }
}
