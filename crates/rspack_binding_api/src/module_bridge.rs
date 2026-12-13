//! JavaScript owns the Module classes; napi_wrap owns their shared native handle.
use std::{
  any::TypeId,
  cell::RefCell,
  ffi::c_void,
  ptr::{self, NonNull},
  rc::Rc,
  sync::{
    LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
  },
};

use napi::{Env, Result, bindgen_prelude::*, sys};
use rspack_collections::{IdentifierMap, IdentifierSet};
use rspack_core::{CompilerId, ModuleIdentifier};
use rspack_napi::OneShotRef;
use rustc_hash::FxHashMap;

use crate::module::{ModuleHandle, ModuleObject};

/// JavaScript class selected when wrapping a native module.
#[doc(hidden)]
#[napi]
pub enum ModuleKind {
  Module = 0,
  Normal = 1,
  Concatenated = 2,
  Context = 3,
  External = 4,
}

impl From<TypeId> for ModuleKind {
  fn from(type_id: TypeId) -> Self {
    if type_id == TypeId::of::<rspack_core::NormalModule>() {
      Self::Normal
    } else if type_id == TypeId::of::<rspack_core::ConcatenatedModule>() {
      Self::Concatenated
    } else if type_id == TypeId::of::<rspack_core::ContextModule>() {
      Self::Context
    } else if type_id == TypeId::of::<rspack_core::ExternalModule>() {
      Self::External
    } else {
      Self::Module
    }
  }
}

static MODULE_TAG_ANCHOR: u8 = 0;

fn module_tag() -> sys::napi_type_tag {
  // Separately loaded bindings have independent compiler registries and may
  // use different ModuleHandle layouts. Their brands must also differ.
  sys::napi_type_tag {
    lower: std::ptr::addr_of!(MODULE_TAG_ANCHOR) as usize as u64,
    upper: 0x8f64_174a_63cb_92d0,
  }
}

struct Instance {
  reference: OneShotRef,
  handle: Rc<ModuleHandle>,
}

type Instances = FxHashMap<CompilerId, IdentifierMap<Instance>>;
thread_local! {
  static MODULE_INSTANCE_REFS: RefCell<Instances> = RefCell::default();
}

static STALE_BUILD_INFO_COUNT: AtomicUsize = AtomicUsize::new(0);
static STALE_BUILD_INFO: LazyLock<Mutex<FxHashMap<CompilerId, IdentifierSet>>> =
  LazyLock::new(Default::default);

pub(crate) fn mark_build_info_stale(compiler_id: CompilerId, identifier: ModuleIdentifier) {
  let mut stale = STALE_BUILD_INFO
    .lock()
    .expect("stale build info lock poisoned");
  if stale.entry(compiler_id).or_default().insert(identifier) {
    STALE_BUILD_INFO_COUNT.fetch_add(1, Ordering::Release);
  }
}

pub(crate) fn take_build_info_stale(
  compiler_id: CompilerId,
  identifier: &ModuleIdentifier,
) -> bool {
  if STALE_BUILD_INFO_COUNT.load(Ordering::Acquire) == 0 {
    return false;
  }
  let mut stale = STALE_BUILD_INFO
    .lock()
    .expect("stale build info lock poisoned");
  let removed = if let Some(modules) = stale.get_mut(&compiler_id) {
    let removed = modules.remove(identifier);
    if modules.is_empty() {
      stale.remove(&compiler_id);
    }
    removed
  } else {
    false
  };
  if removed {
    STALE_BUILD_INFO_COUNT.fetch_sub(1, Ordering::AcqRel);
  }
  removed
}

pub(crate) fn is_current_handle(handle: &ModuleHandle) -> bool {
  MODULE_INSTANCE_REFS.with_borrow(|instances| {
    instances
      .get(&handle.compiler_id)
      .and_then(|modules| modules.get(&handle.identifier))
      .is_some_and(|instance| ptr::eq(instance.handle.as_ref(), handle))
  })
}

/// The caller must root `value` in the current handle scope for the entire borrow.
/// Only shared access escapes; handle mutation uses Cell/RefCell, and core module
/// mutation retains the existing loader-phase contract.
pub(crate) unsafe fn unwrap<'a>(
  env: sys::napi_env,
  value: sys::napi_value,
) -> Result<&'a ModuleHandle> {
  Ok(unsafe { unwrap_ptr(env, value)?.as_ref() })
}

/// The caller must root `value` on the owning JS thread during this call.
pub(crate) unsafe fn retain_handle(
  env: sys::napi_env,
  value: sys::napi_value,
) -> Result<Rc<ModuleHandle>> {
  let data = unwrap_ptr(env, value)?.as_ptr();
  // SAFETY: napi_wrap owns an Rc for the lifetime of the JS receiver.
  unsafe {
    Rc::increment_strong_count(data);
    Ok(Rc::from_raw(data))
  }
}

fn unwrap_ptr(env: sys::napi_env, value: sys::napi_value) -> Result<NonNull<ModuleHandle>> {
  let mut matches = false;
  check_status!(unsafe {
    sys::napi_check_object_type_tag(env, value, &module_tag(), &mut matches)
  })?;
  if !matches {
    return Err(Error::from_reason("Invalid Module receiver"));
  }
  let mut data = ptr::null_mut();
  check_status!(unsafe { sys::napi_unwrap(env, value, &mut data) })?;
  NonNull::new(data.cast()).ok_or_else(|| Error::from_reason("Invalid Module receiver"))
}

unsafe extern "C" fn finalize(_env: sys::napi_env, data: *mut c_void, _hint: *mut c_void) {
  // The cache and JS object have separate Rc owners. Environment teardown may
  // finalize JS before compiler cleanup, so neither owner may invalidate the other.
  drop(unsafe { Rc::from_raw(data.cast::<ModuleHandle>()) });
}

pub(crate) fn to_jsobject(env: &Env, mut value: ModuleObject) -> Result<Object<'_>> {
  let is_worker = value.is_worker();
  if is_worker {
    if !crate::js_tasks::is_worker_subscribed() {
      return Err(napi::Error::from_reason("JS task subscription has closed"));
    }
  } else {
    let cached = MODULE_INSTANCE_REFS.with_borrow(|instances| -> Result<Option<_>> {
      let Some(instance) = instances
        .get(&value.compiler_id)
        .and_then(|modules| modules.get(&value.identifier))
      else {
        return Ok(None);
      };
      let object = unsafe { ToNapiValue::to_napi_value(env.raw(), &instance.reference)? };
      if value.has_ptr() {
        instance.handle.set_direct_access(&mut value);
      }
      let stale_handle = take_build_info_stale(value.compiler_id, &value.identifier)
        .then(|| Rc::clone(&instance.handle));
      Ok(Some((Object::from_raw(env.raw(), object), stale_handle)))
    })?;
    if let Some((object, stale_handle)) = cached {
      if let Some(handle) = stale_handle
        && let Some(mut build_info) = handle.get_build_info_ref(env)?
      {
        crate::build_info::refresh_build_info_extras(env, &handle, &mut build_info)?;
      }
      return Ok(object);
    }
    take_build_info_stale(value.compiler_id, &value.identifier);
  }
  let kind = ModuleKind::from(value.type_id);
  let compiler_id = value.compiler_id;
  let identifier = value.identifier;
  let handle = Rc::new(ModuleHandle::new(value));
  let object = crate::js_helpers::create_module(env, compiler_id, kind)?;
  wrap(env, object, &handle)?;
  if is_worker {
    return Ok(object);
  }
  let reference = OneShotRef::new(env.raw(), object).inspect_err(|_| {
    // A helper may have retained this JS object. If cache insertion fails,
    // there will be no revocation entry to clear its loader-scoped pointer.
    handle.revoke_direct_access();
  })?;
  MODULE_INSTANCE_REFS.with_borrow_mut(|instances| {
    instances
      .entry(compiler_id)
      .or_default()
      .insert(identifier, Instance { reference, handle });
  });
  Ok(object)
}

fn wrap(env: &Env, object: Object<'_>, handle: &Rc<ModuleHandle>) -> Result<()> {
  let data = Rc::into_raw(Rc::clone(handle));
  let status = unsafe {
    sys::napi_wrap(
      env.raw(),
      object.raw(),
      data.cast_mut().cast(),
      Some(finalize),
      ptr::null_mut(),
      ptr::null_mut(),
    )
  };
  if status != sys::Status::napi_ok {
    drop(unsafe { Rc::from_raw(data) });
    check_status!(status)?;
  }
  if let Err(error) =
    check_status!(unsafe { sys::napi_type_tag_object(env.raw(), object.raw(), &module_tag()) })
  {
    handle.revoke_direct_access();
    return Err(error);
  }
  Ok(())
}

pub(crate) fn cleanup_compiler(compiler_id: &CompilerId) {
  if STALE_BUILD_INFO_COUNT.load(Ordering::Acquire) != 0 {
    let mut stale = STALE_BUILD_INFO
      .lock()
      .expect("stale build info lock poisoned");
    if let Some(modules) = stale.remove(compiler_id) {
      STALE_BUILD_INFO_COUNT.fetch_sub(modules.len(), Ordering::AcqRel);
    }
  }
  let removed = MODULE_INSTANCE_REFS.with_borrow_mut(|instances| instances.remove(compiler_id));
  if let Some(modules) = &removed {
    for instance in modules.values() {
      instance.handle.revoke_direct_access();
    }
  }
  drop(removed);
}

pub(crate) fn cleanup_modules(compiler_id: &CompilerId, identifiers: &[ModuleIdentifier]) {
  if STALE_BUILD_INFO_COUNT.load(Ordering::Acquire) != 0 {
    let mut stale = STALE_BUILD_INFO
      .lock()
      .expect("stale build info lock poisoned");
    if let Some(modules) = stale.get_mut(compiler_id) {
      let mut removed_count = 0;
      for identifier in identifiers {
        if modules.remove(identifier) {
          removed_count += 1;
        }
      }
      if modules.is_empty() {
        stale.remove(compiler_id);
      }
      if removed_count > 0 {
        STALE_BUILD_INFO_COUNT.fetch_sub(removed_count, Ordering::AcqRel);
      }
    }
  }
  let removed = MODULE_INSTANCE_REFS.with_borrow_mut(|instances| {
    let mut removed = Vec::new();
    if let Some(modules) = instances.get_mut(compiler_id) {
      for identifier in identifiers {
        if let Some(instance) = modules.remove(identifier) {
          removed.push(instance);
        }
      }
    }
    removed
  });
  for instance in &removed {
    instance.handle.revoke_direct_access();
  }
  drop(removed);
}
