use std::{
  ffi::CStr,
  marker::PhantomData,
  os::raw::c_void,
  ptr::{self, NonNull},
  sync::{
    Arc, RwLock,
    atomic::{AtomicUsize, Ordering},
  },
};

use napi::{Env, Result, check_status, sys};

const JS_CALLBACK_ASYNC_RESOURCE_NAME: &CStr = c"napi_js_callback";

struct DeferredData<Resolver: FnOnce(Env)> {
  resolver: Resolver,
}

struct JsCallbackInfo {
  // `Some(tsfn)` while the native threadsafe function is live; `None` once
  // either `napi_js_finalize_cb` or the last `JsCallback::drop` has invalidated it.
  tsfn: RwLock<Option<NonNull<sys::napi_threadsafe_function__>>>,
  // Number of live Rust `JsCallback` handles. Kept separate from `Arc`'s strong
  // count so `napi_js_finalize_cb` can hold a strong `Arc<JsCallbackInfo>` and
  // always synchronize finalization with `Drop` under the same lock.
  handles: AtomicUsize,
}

// SAFETY: Access to the raw `napi_threadsafe_function` is synchronized through
// `tsfn`: callers hold a read lock while invoking `napi_call_threadsafe_function`,
// the last `JsCallback::drop` holds a write lock while releasing the native
// handle, and `napi_js_finalize_cb` holds a write lock to clear it before Node
// destroys the native TSFN.
unsafe impl Send for JsCallbackInfo {}
unsafe impl Sync for JsCallbackInfo {}

impl JsCallbackInfo {
  fn release_handle(&self) {
    if self.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
      let mut guard = self.tsfn.write().unwrap_or_else(|e| e.into_inner());
      if let Some(tsfn) = guard.take() {
        // Release while holding the write lock so `napi_js_finalize_cb` cannot
        // return and let Node free the native TSFN before this call completes.
        // Ignore non-ok statuses (e.g. `napi_closing`) to avoid panicking in Drop.
        let _ = unsafe {
          sys::napi_release_threadsafe_function(
            tsfn.as_ptr(),
            sys::ThreadsafeFunctionReleaseMode::release,
          )
        };
      }
    }
  }
}

pub struct JsCallback<Resolver: FnOnce(Env)> {
  callback_info: Arc<JsCallbackInfo>,
  _resolver: PhantomData<Resolver>,
}

unsafe impl<Resolver: FnOnce(Env)> Send for JsCallback<Resolver> {}
unsafe impl<Resolver: FnOnce(Env)> Sync for JsCallback<Resolver> {}

impl<Resolver: FnOnce(Env)> JsCallback<Resolver> {
  /// # Safety
  /// The provided `env` must be a valid `napi_env`.
  pub unsafe fn new(env: sys::napi_env) -> Result<Self> {
    #[cfg(not(target_family = "wasm"))]
    napi::bindgen_prelude::retain_current_module_for_unload_safety();

    let mut async_resource_name = ptr::null_mut();
    check_status!(
      unsafe {
        sys::napi_create_string_utf8(
          env,
          JS_CALLBACK_ASYNC_RESOURCE_NAME.as_ptr(),
          JS_CALLBACK_ASYNC_RESOURCE_NAME.count_bytes() as isize,
          &mut async_resource_name,
        )
      },
      "Create async resource name in JsCallback failed"
    )?;

    let callback_info = Arc::new(JsCallbackInfo {
      tsfn: RwLock::new(None),
      handles: AtomicUsize::new(1),
    });
    let finalize_data_guard =
      scopeguard::guard(Arc::into_raw(Arc::clone(&callback_info)), |data| unsafe {
        drop(Arc::from_raw(data));
      });
    let mut tsfn = ptr::null_mut();
    check_status!(
      unsafe {
        sys::napi_create_threadsafe_function(
          env,
          ptr::null_mut(),
          ptr::null_mut(),
          async_resource_name,
          0,
          1,
          (*finalize_data_guard).cast_mut().cast(),
          Some(napi_js_finalize_cb),
          ptr::null_mut(),
          Some(napi_js_callback::<Resolver>),
          &mut tsfn,
        )
      },
      "Create threadsafe function in JsCallback failed"
    )?;
    scopeguard::ScopeGuard::into_inner(finalize_data_guard);
    *callback_info
      .tsfn
      .write()
      .unwrap_or_else(|e| e.into_inner()) = NonNull::new(tsfn);
    let callback = Self {
      callback_info,
      _resolver: PhantomData,
    };
    check_status!(unsafe { sys::napi_unref_threadsafe_function(env, tsfn) })?;

    Ok(callback)
  }

  /// The provided function will be called from the JavaScript thread
  pub fn call(&self, resolver: Resolver) {
    let _ = self.try_call(resolver);
  }

  /// Schedules `resolver` on the JavaScript thread, returning `false` if the
  /// target environment is already closing or finalized.
  pub fn try_call(&self, resolver: Resolver) -> bool {
    let mut reclaimed: Option<Box<DeferredData<Resolver>>> = None;
    let status = {
      let guard = self
        .callback_info
        .tsfn
        .read()
        .unwrap_or_else(|e| e.into_inner());
      if let Some(tsfn) = *guard {
        let raw = Box::into_raw(Box::new(DeferredData { resolver }));

        // Call back into the JS thread via a threadsafe function. This results in napi_js_callback being called.
        let status = unsafe {
          sys::napi_call_threadsafe_function(
            tsfn.as_ptr(),
            raw.cast(),
            sys::ThreadsafeFunctionCallMode::nonblocking,
          )
        };
        if status != sys::Status::napi_ok {
          // Ownership did not transfer to Node-API; reclaim and drop outside the lock.
          reclaimed = Some(unsafe { Box::from_raw(raw) });
        }
        status
      } else {
        sys::Status::napi_closing
      }
    };
    drop(reclaimed);
    status == sys::Status::napi_ok
  }
}

impl<Resolver: FnOnce(Env)> Clone for JsCallback<Resolver> {
  fn clone(&self) -> Self {
    let prev = self.callback_info.handles.fetch_add(1, Ordering::Relaxed);
    if prev > isize::MAX as usize {
      std::process::abort();
    }
    Self {
      callback_info: Arc::clone(&self.callback_info),
      _resolver: PhantomData,
    }
  }
}

impl<Resolver: FnOnce(Env)> Drop for JsCallback<Resolver> {
  fn drop(&mut self) {
    self.callback_info.release_handle();
  }
}

unsafe extern "C" fn napi_js_finalize_cb(
  _env: sys::napi_env,
  finalize_data: *mut c_void,
  _finalize_hint: *mut c_void,
) {
  let callback_info = unsafe { Arc::<JsCallbackInfo>::from_raw(finalize_data.cast()) };
  let mut guard = callback_info
    .tsfn
    .write()
    .unwrap_or_else(|e| e.into_inner());
  *guard = None;
}

unsafe extern "C" fn napi_js_callback<Resolver: FnOnce(Env)>(
  env: sys::napi_env,
  _js_callback: sys::napi_value,
  _context: *mut c_void,
  data: *mut c_void,
) {
  if data.is_null() {
    return;
  }
  let deferred_data = unsafe { Box::<DeferredData<Resolver>>::from_raw(data.cast()) };
  if env.is_null() {
    return;
  }
  (deferred_data.resolver)(Env::from_raw(env));
}
