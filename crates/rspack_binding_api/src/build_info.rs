use std::rc::{Rc, Weak};

use napi::{
  Either, Env, JsString, JsValue, Unknown,
  bindgen_prelude::{Either3, FromNapiMutRef, Object, ToNapiValue, ValidateNapiValue},
};
use rspack_core::{
  CompilationAssets, CompilerId, FreezeLock, ModuleIdentifier, Reflector, WeakBindingCell,
};

use crate::{
  extras::{ExtrasSyncState, JsExtraKeySync, JsExtrasDelta},
  module::ModuleHandle,
};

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

fn with_module_ref<T>(
  module: &Weak<ModuleHandle>,
  compiler_id: CompilerId,
  identifier: &ModuleIdentifier,
  f: impl FnOnce(&dyn rspack_core::Module) -> napi::Result<T>,
) -> napi::Result<T> {
  if let Some(module) = module.upgrade() {
    return module.with_local_ref(f);
  }
  ModuleHandle::with_module_by_id(compiler_id, identifier, |_, module| f(module))
}

#[napi(object, object_from_js = false)]
pub struct JsBuildInfoInit {
  pub target: KnownBuildInfo,
  pub track_dirty: bool,
}

#[napi]
pub struct KnownBuildInfo {
  module: Weak<ModuleHandle>,
  compiler_id: CompilerId,
  identifier: ModuleIdentifier,
  extras_sync: ExtrasSyncState,
}

impl KnownBuildInfo {
  pub(crate) fn new(module: &Rc<ModuleHandle>) -> Self {
    Self {
      module: Rc::downgrade(module),
      compiler_id: module.compiler_id,
      identifier: module.identifier,
      extras_sync: ExtrasSyncState::default(),
    }
  }

  fn with_ref<T>(
    &self,
    f: impl FnOnce(&dyn rspack_core::Module) -> napi::Result<T>,
  ) -> napi::Result<T> {
    with_module_ref(&self.module, self.compiler_id, &self.identifier, f)
  }

  fn with_ref_and_sync<T>(
    &mut self,
    f: impl FnOnce(&dyn rspack_core::Module, &mut ExtrasSyncState) -> napi::Result<T>,
  ) -> napi::Result<T> {
    let extras_sync = &mut self.extras_sync;
    with_module_ref(&self.module, self.compiler_id, &self.identifier, |module| {
      f(module, extras_sync)
    })
  }

  fn with_mut_and_sync<T>(
    &mut self,
    f: impl FnOnce(&mut dyn rspack_core::Module, &mut ExtrasSyncState) -> napi::Result<T>,
  ) -> napi::Result<T> {
    let extras_sync = &mut self.extras_sync;
    if let Some(module) = self.module.upgrade() {
      return module.with_mut(|module| f(module, extras_sync));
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

#[napi]
pub fn build_info_sync_extra_key<'env>(
  env: &'env Env,
  build_info: &mut KnownBuildInfo,
  key: JsString<'_>,
  ack_only: bool,
) -> napi::Result<Either3<bool, JsExtraKeySync<'env>, JsExtrasDelta<'env>>> {
  build_info
    .with_ref_and_sync(|module, extras_sync| {
      Ok(extras_sync.sync_key(env, &module.build_info().extras, key, ack_only))
    })
    .unwrap_or(Ok(Either3::A(false)))
}

#[napi]
pub fn build_info_sync_extras<'env>(
  env: &'env Env,
  build_info: &mut KnownBuildInfo,
) -> napi::Result<Either<bool, JsExtrasDelta<'env>>> {
  build_info
    .with_ref_and_sync(|module, extras_sync| {
      Ok(extras_sync.sync_all(env, &module.build_info().extras))
    })
    .unwrap_or(Ok(Either::A(false)))
}

#[napi(ts_args_type = "buildInfo: KnownBuildInfo, keys: Array<string>, values: Array<unknown>")]
pub fn build_info_commit_extras(
  env: &Env,
  build_info: Object<'_>,
  keys: Vec<String>,
  values: Vec<Unknown<'_>>,
) -> napi::Result<u32> {
  unsafe {
    <&KnownBuildInfo>::validate(env.raw(), build_info.raw())?;
  }
  // Convert JS values before borrowing KnownBuildInfo or the module because
  // nested user getters can re-enter BuildInfo or the module cache.
  let changes = ExtrasSyncState::convert_commit_changes(keys, values)?;
  if changes.is_empty() {
    return Ok(0);
  }

  let _borrow_scope = unsafe { napi::bindgen_prelude::NativeBorrowScope::new() };
  let this: &mut KnownBuildInfo =
    unsafe { FromNapiMutRef::from_napi_mut_ref(env.raw(), build_info.raw())? };
  this.with_mut_and_sync(|module, extras_sync| {
    Ok(extras_sync.apply_commit_changes(
      &mut module.build_result_mut().build_info_mut().extras,
      changes,
    ))
  })
}
