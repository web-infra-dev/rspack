use std::cell::RefCell;

use napi::{Env, JsValue, bindgen_prelude::*};
use rspack_napi::WeakRef;

use crate::{module_bridge::ModuleKind, symbols};

struct WorkerJsHelperRefs {
  create_module: ObjectRef<false>,
  create_description_file_data: ObjectRef<false>,
}

thread_local! {
  static WORKER_JS_HELPERS: RefCell<Option<WorkerJsHelperRefs>> = const { RefCell::new(None) };
}

pub(crate) fn register_worker_js_helpers(env: &Env, helpers: JsHelpers<'_>) -> napi::Result<()> {
  WORKER_JS_HELPERS.with(|slot| {
    if slot.borrow().is_some() {
      return Ok(());
    }
    let create_module = helpers.create_module.coerce_to_object()?.create_ref()?;
    let create_description_file_data = match helpers
      .create_description_file_data
      .coerce_to_object()
      .and_then(|object| object.create_ref())
    {
      Ok(reference) => reference,
      Err(error) => {
        let _ = create_module.unref(env);
        return Err(error);
      }
    };
    if let Err(error) = env.add_env_cleanup_hook(env.raw(), |raw_env| {
      let removed = WORKER_JS_HELPERS.with(|slot| slot.borrow_mut().take());
      if let Some(refs) = removed {
        let env = Env::from(raw_env);
        let _ = refs.create_module.unref(&env);
        let _ = refs.create_description_file_data.unref(&env);
      }
    }) {
      let _ = create_module.unref(env);
      let _ = create_description_file_data.unref(env);
      return Err(error);
    }
    *slot.borrow_mut() = Some(WorkerJsHelperRefs {
      create_module,
      create_description_file_data,
    });
    Ok(())
  })
}

pub(crate) fn has_worker_js_helpers() -> bool {
  WORKER_JS_HELPERS.with(|slot| slot.borrow().is_some())
}

pub(crate) fn create_worker_module<'env>(
  env: &'env Env,
  kind: ModuleKind,
) -> napi::Result<Object<'env>> {
  let function_obj = WORKER_JS_HELPERS.with(|slot| {
    let borrow = slot.borrow();
    let refs = borrow.as_ref().ok_or_else(|| {
      napi::Error::from_reason("Worker JS helpers have not been registered in this thread")
    })?;
    refs.create_module.get_value(env)
  })?;
  let function = unsafe {
    Function::<FnArgs<(ModuleKind,)>, Object<'env>>::from_napi_value(env.raw(), function_obj.raw())?
  };
  function.call((kind,).into())
}

pub(crate) fn create_worker_description_file_data<'env>(
  env: &'env Env,
  read: Function<'_, Option<String>, napi::sys::napi_value>,
) -> napi::Result<Object<'env>> {
  let function_obj = WORKER_JS_HELPERS.with(|slot| {
    let borrow = slot.borrow();
    let refs = borrow.as_ref().ok_or_else(|| {
      napi::Error::from_reason("Worker JS helpers have not been registered in this thread")
    })?;
    refs.create_description_file_data.get_value(env)
  })?;
  let function =
    unsafe { Function::<_, Object<'env>>::from_napi_value(env.raw(), function_obj.raw())? };
  function.call(read)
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
}

/// Weak handles to JS-owned helper functions. Callers must pin the JS owner
/// and release native borrows before invoking these synchronous helpers.
pub(crate) struct JsHelperRefs {
  create_module: WeakRef,
  create_description_file_data: WeakRef,
  apply_indexed_array_updates: WeakRef,
  swap_remove_array_elements: WeakRef,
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
    };
    owner.define_properties(&[Property::new()
      .with_name(env, env.symbol_for(symbols::JS_HELPERS_SYMBOL)?)?
      .with_napi_value(env, helpers)?
      .with_property_attributes(PropertyAttributes::Default)])?;
    Ok(references)
  }

  pub(crate) fn create_module<'env>(
    &self,
    env: &'env Env,
    kind: ModuleKind,
  ) -> napi::Result<Object<'env>> {
    // The caller pins the Compiler, which owns this JS helper, until the call returns.
    let function = unsafe {
      Function::<FnArgs<(ModuleKind,)>, Object<'env>>::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.create_module)?,
      )?
    };
    function.call((kind,).into())
  }

  pub(crate) fn create_description_file_data<'env>(
    &self,
    env: &'env Env,
    read: Function<'_, Option<String>, napi::sys::napi_value>,
  ) -> napi::Result<Object<'env>> {
    let function = unsafe {
      Function::<_, Object>::from_napi_value(
        env.raw(),
        ToNapiValue::to_napi_value(env.raw(), &self.create_description_file_data)?,
      )?
    };
    function.call(read)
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
