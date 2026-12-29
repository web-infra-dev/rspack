use std::cell::RefCell;

use napi::{Env, JsString, JsValue, Property, bindgen_prelude::*};
use rspack_core::CompilerId;
use rspack_napi::{OneShotRef, WeakRef};

use crate::{module_bridge::ModuleKind, symbols};

type HydrateBuildInfoFn<'env> = Function<
  'env,
  FnArgs<(
    Object<'env>,
    Vec<JsString<'env>>,
    Vec<Either<JsString<'env>, BufferSlice<'env>>>,
  )>,
  (),
>;

struct WorkerJsHelpers {
  _owner: OneShotRef,
  refs: JsHelperRefs,
}

thread_local! {
  static WORKER_JS_HELPERS: RefCell<Option<WorkerJsHelpers>> = const { RefCell::new(None) };
}

pub(crate) fn register_worker_js_helpers(env: &Env, helpers: JsHelpers<'_>) -> napi::Result<()> {
  WORKER_JS_HELPERS.with(|slot| {
    if slot.borrow().is_some() {
      return Ok(());
    }
    let mut owner = Object::new(env)?;
    let refs = JsHelperRefs::new(env, &mut owner, helpers)?;
    let owner = OneShotRef::new(env.raw(), owner)?;
    env.add_env_cleanup_hook((), |_| {
      WORKER_JS_HELPERS.with(|slot| slot.borrow_mut().take());
    })?;
    *slot.borrow_mut() = Some(WorkerJsHelpers {
      _owner: owner,
      refs,
    });
    Ok(())
  })
}

pub(crate) fn create_module<'env>(
  env: &'env Env,
  compiler_id: CompilerId,
  kind: ModuleKind,
) -> napi::Result<Object<'env>> {
  let worker_fn = WORKER_JS_HELPERS.with(|slot| {
    slot
      .borrow()
      .as_ref()
      .map(|helpers| helpers.refs.create_module_fn(env))
      .transpose()
  })?;
  if let Some(function) = worker_fn {
    return function.call((kind,).into());
  }
  // Root the JS Compiler while calling its helper, and release every cache/core
  // borrow before entering JS. The helper captures no Compiler or Compilation.
  let compiler = crate::upgrade_compiler(env, compiler_id)?;
  compiler
    .js_helpers
    .create_module_fn(env)?
    .call((kind,).into())
}

pub(crate) fn create_description_file_data<'env>(
  env: &'env Env,
  compiler_id: CompilerId,
  read: Function<'_, Option<String>, napi::sys::napi_value>,
) -> napi::Result<Object<'env>> {
  let worker_fn = WORKER_JS_HELPERS.with(|slot| {
    slot
      .borrow()
      .as_ref()
      .map(|helpers| helpers.refs.create_description_file_data_fn(env))
      .transpose()
  })?;
  if let Some(function) = worker_fn {
    return function.call(read);
  }
  let compiler = crate::upgrade_compiler(env, compiler_id)?;
  compiler
    .js_helpers
    .create_description_file_data_fn(env)?
    .call(read)
}

pub(crate) fn hydrate_build_info<'env>(
  env: &'env Env,
  compiler_id: CompilerId,
  target: Object<'env>,
  keys: Vec<JsString<'env>>,
  values: Vec<Either<JsString<'env>, BufferSlice<'env>>>,
) -> napi::Result<()> {
  let worker_fn = WORKER_JS_HELPERS.with(|slot| {
    slot
      .borrow()
      .as_ref()
      .map(|helpers| helpers.refs.hydrate_build_info_fn(env))
      .transpose()
  })?;
  if let Some(function) = worker_fn {
    return function.call((target, keys, values).into());
  }
  let compiler = crate::upgrade_compiler(env, compiler_id)?;
  compiler
    .js_helpers
    .hydrate_build_info_fn(env)?
    .call((target, keys, values).into())
}

#[napi(object)]
pub struct JsHelpers<'env> {
  #[napi(ts_type = "(kind: ModuleKind) => Module")]
  pub create_module: Function<'env>,
  #[napi(ts_type = "(read: { (): string[]; (key: string): unknown }) => object")]
  pub create_description_file_data: Function<'env>,
  #[napi(ts_type = "<T>(source: ReadonlyArray<T>, target: T[], commands: Uint32Array) => void")]
  pub apply_indexed_array_updates: Function<'env>,
  #[napi(ts_type = "<T>(array: T[], removedIndices: Uint32Array) => void")]
  pub swap_remove_array_elements: Function<'env>,
  #[napi(
    ts_type = "(target: BuildInfo, keys: Array<string>, values: Array<string | Buffer>) => void"
  )]
  pub hydrate_build_info: Function<'env>,
}

/// Weak handles to JS-owned helper functions. Callers must pin the JS owner
/// and release native borrows before invoking these synchronous helpers.
pub(crate) struct JsHelperRefs {
  create_module: WeakRef,
  create_description_file_data: WeakRef,
  apply_indexed_array_updates: WeakRef,
  swap_remove_array_elements: WeakRef,
  hydrate_build_info: WeakRef,
}

impl JsHelperRefs {
  pub(crate) fn new(
    env: &Env,
    owner: &mut Object<'_>,
    helpers: JsHelpers<'_>,
  ) -> napi::Result<Self> {
    let references = Self {
      create_module: WeakRef::new(env.raw(), &mut helpers.create_module.coerce_to_object()?)?,
      create_description_file_data: WeakRef::new(
        env.raw(),
        &mut helpers.create_description_file_data.coerce_to_object()?,
      )?,
      apply_indexed_array_updates: WeakRef::new(
        env.raw(),
        &mut helpers.apply_indexed_array_updates.coerce_to_object()?,
      )?,
      swap_remove_array_elements: WeakRef::new(
        env.raw(),
        &mut helpers.swap_remove_array_elements.coerce_to_object()?,
      )?,
      hydrate_build_info: WeakRef::new(
        env.raw(),
        &mut helpers.hydrate_build_info.coerce_to_object()?,
      )?,
    };
    owner.define_properties(&[Property::new()
      .with_name(env, env.symbol_for(symbols::JS_HELPERS_SYMBOL)?)?
      .with_napi_value(env, helpers)?
      .with_property_attributes(PropertyAttributes::Default)])?;
    Ok(references)
  }

  fn create_module_fn<'env>(
    &self,
    env: &'env Env,
  ) -> napi::Result<Function<'env, FnArgs<(ModuleKind,)>, Object<'env>>> {
    // The caller pins the JS owner of this helper until the call returns.
    unsafe {
      Function::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.create_module)?,
      )
    }
  }

  fn create_description_file_data_fn<'env, 'read>(
    &self,
    env: &'env Env,
  ) -> napi::Result<
    Function<'env, Function<'read, Option<String>, napi::sys::napi_value>, Object<'env>>,
  > {
    unsafe {
      Function::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.create_description_file_data)?,
      )
    }
  }

  fn hydrate_build_info_fn<'env>(&self, env: &'env Env) -> napi::Result<HydrateBuildInfoFn<'env>> {
    unsafe {
      Function::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.hydrate_build_info)?,
      )
    }
  }

  pub(crate) fn swap_remove_array_elements(
    &self,
    env: &Env,
    array: Array<'_>,
    removed_indices: &Uint32ArraySlice<'_>,
  ) -> napi::Result<()> {
    // SAFETY: construction validates this function; the caller pins its JS
    // owner until this synchronous call finishes.
    let function = unsafe {
      Function::<FnArgs<(Array, &Uint32ArraySlice)>, ()>::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.swap_remove_array_elements)?,
      )?
    };
    function.call((array, removed_indices).into())
  }
}

/// Let the JS owner hold the value, so GC can see its entire ownership graph.
pub(crate) fn js_owned_ref(
  env: &Env,
  owner: &mut Object<'_>,
  name: &str,
  mut value: Object<'_>,
) -> napi::Result<WeakRef> {
  let reference = WeakRef::new(env.raw(), &mut value)?;
  owner.define_properties(&[Property::new()
    .with_name(env, env.symbol_for(name)?)?
    .with_value(&value)
    .with_property_attributes(PropertyAttributes::Default)])?;
  Ok(reference)
}

/// One synchronous update using call-scoped source indices. Callers release
/// native borrows and pin the JS helper owner before applying the update.
#[derive(Default)]
pub(crate) struct IndexedArrayUpdate<'env> {
  pub(crate) source: Option<Array<'env>>,
  pub(crate) target: Option<Array<'env>>,
  // [mode, final length, ...payload].
  // Fill (0) uses source indices; Patch (1) uses target/source index pairs.
  pub(crate) commands: Vec<u32>,
}

impl IndexedArrayUpdate<'_> {
  pub(crate) fn apply(self, env: &Env, helpers: &JsHelperRefs) -> napi::Result<()> {
    if self.commands.is_empty() {
      return Ok(());
    }
    // SAFETY: construction validates this function; the caller pins its JS
    // owner until this synchronous call finishes.
    let function = unsafe {
      Function::<FnArgs<(Array, Array, Uint32ArraySlice)>, ()>::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &helpers.apply_indexed_array_updates)?,
      )?
    };
    let commands = Uint32ArraySlice::from_data(env, self.commands)?;
    function.call(
      (
        self
          .source
          .expect("nonempty indexed array update has a source array"),
        self
          .target
          .expect("nonempty indexed array update has a target array"),
        commands,
      )
        .into(),
    )
  }
}
