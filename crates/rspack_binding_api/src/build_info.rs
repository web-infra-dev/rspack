use std::{
  cell::RefCell,
  rc::{Rc, Weak},
  sync::LazyLock,
};

use napi::{
  Env, JsString, JsValue, Property, Unknown,
  bindgen_prelude::{
    Array, FromNapiMutRef, FromNapiValue, JsObjectValue, Object, ToNapiValue, ValidateNapiValue,
  },
};
use rspack_core::{
  CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, Reflector, WeakBindingCell,
};
use rspack_intern::{Atom, IndexAtomMap};
use rspack_napi::unknown_to_json_value;
use rustc_hash::FxHashSet;

use crate::module::ModuleHandle;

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

#[napi(ts_return_type = "Assets")]
pub fn build_info_get_assets(build_info: &KnownBuildInfo) -> napi::Result<Reflector> {
  build_info.with_ref(|module| Ok(module.build_info().assets.reflector()))
}

#[napi]
pub fn build_info_get_dependencies<'env>(
  env: &'env Env,
  build_info: &KnownBuildInfo,
  kind: u32,
) -> napi::Result<Unknown<'env>> {
  let result = build_info.with_ref(|module| {
    let dependencies = &module.build_info().dependencies;
    let set = match kind {
      0 => &dependencies.file,
      1 => &dependencies.context,
      2 => &dependencies.missing,
      3 => &dependencies.build,
      _ => {
        return Err(napi::Error::from_reason(format!(
          "Invalid buildInfo dependency kind: {kind}"
        )));
      }
    };
    set
      .iter()
      .map(|dependency| env.create_string(dependency.as_str()))
      .collect::<napi::Result<Vec<JsString>>>()
  });
  let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), result)? };
  Ok(unsafe { Unknown::from_raw_unchecked(env.raw(), raw) })
}

#[napi(ts_args_type = "buildInfo: KnownBuildInfo")]
pub fn build_info_commit_extras(env: &Env, build_info: Object<'_>) -> napi::Result<()> {
  unsafe {
    <&KnownBuildInfo>::validate(env.raw(), build_info.raw())?;
  }
  // Reading custom properties can invoke user getters that re-enter
  // BuildInfo or the module cache. Finish that work before borrowing either.
  let mut extras = IndexAtomMap::default();
  let names = Array::from_unknown(build_info.get_property_names()?.to_unknown())?;
  for index in 0..names.len() {
    if let Some(name) = names.get::<String>(index)?
      && !KNOWN_BUILD_INFO_FIELD_NAMES.contains(name.as_str())
    {
      let value = build_info.get_named_property::<Unknown>(&name)?;
      if let Some(json_value) = unknown_to_json_value(value)? {
        extras.insert(Atom::from(name), json_value);
      }
    }
  }

  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let this: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(env.raw(), build_info.raw())? };
  this.with_mut(|module| {
    module
      .build_result_mut()
      .build_info_mut()
      .extras
      .replace(extras);
    Ok(())
  })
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

thread_local! {
  static BUILD_INFO_PROPERTIES_BUFFER: RefCell<Vec<Property>> = const { RefCell::new(Vec::new()) };
}

impl ToNapiValue for BuildInfo<'_> {
  unsafe fn to_napi_value(
    env: napi::sys::napi_env,
    val: Self,
  ) -> napi::Result<napi::sys::napi_value> {
    unsafe {
      let known = KnownBuildInfo::new(val.module);
      let napi_val = ToNapiValue::to_napi_value(env, known)?;
      let mut object = Object::from_raw(env, napi_val);

      BUILD_INFO_PROPERTIES_BUFFER.with(|ref_cell| {
        let mut properties = ref_cell.borrow_mut();
        properties.clear();
        val.module.with_local_ref(|module| {
          let extras = &module.build_info().extras;
          properties.reserve(extras.len());
          for (key, value) in extras.iter() {
            let napi_val = ToNapiValue::to_napi_value(env, value)?;
            properties.push(
              Property::new()
                .with_utf8_name(key.as_str())?
                .with_value(&Object::from_raw(env, napi_val)),
            );
          }
          Ok(())
        })?;
        if !properties.is_empty() {
          object.define_properties(&properties)?;
        }
        Ok::<_, napi::Error>(())
      })?;

      Ok(napi_val)
    }
  }
}
