use std::{
  ffi::CStr,
  marker::PhantomData,
  os::raw::c_void,
  ptr,
  sync::{Arc, Weak},
};

use napi::{Env, Result, check_status, sys, threadsafe_function::ThreadsafeFunctionHandle};

const JS_CALLBACK_ASYNC_RESOURCE_NAME: &CStr = c"napi_js_callback";

struct DeferredData<Resolver: FnOnce(Env)> {
  resolver: Resolver,
}

pub struct JsCallback<Resolver: FnOnce(Env)> {
  handle: Arc<ThreadsafeFunctionHandle>,
  _resolver: PhantomData<Resolver>,
}

unsafe impl<Resolver: FnOnce(Env)> Send for JsCallback<Resolver> {}
unsafe impl<Resolver: FnOnce(Env)> Sync for JsCallback<Resolver> {}

impl<Resolver: FnOnce(Env)> JsCallback<Resolver> {
  /// # Safety
  /// The provided `env` must be a valid `napi_env`.
  pub unsafe fn new(env: sys::napi_env) -> Result<Self> {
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

    let handle = ThreadsafeFunctionHandle::null();
    let finalize_data_guard =
      scopeguard::guard(Arc::downgrade(&handle).into_raw(), |data| unsafe {
        drop(Weak::from_raw(data));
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
    handle.set_raw(tsfn);
    check_status!(unsafe { sys::napi_unref_threadsafe_function(env, tsfn) })?;

    Ok(Self {
      handle,
      _resolver: PhantomData,
    })
  }

  /// The provided function will be called from the JavaScript thread
  pub fn call(&self, resolver: Resolver) {
    let _ = self.try_call(resolver);
  }

  /// Schedules `resolver` on the JavaScript thread, returning `false` if the
  /// target environment is already closing or finalized.
  pub fn try_call(&self, resolver: Resolver) -> bool {
    let mut pending = Some(resolver);
    let mut reclaimed: Option<Box<DeferredData<Resolver>>> = None;
    let status = self.handle.with_read_aborted(|aborted| {
      if aborted {
        return sys::Status::napi_closing;
      }
      let resolver = pending.take().expect("pending resolver present");
      let raw = Box::into_raw(Box::new(DeferredData { resolver }));

      // Call back into the JS thread via a threadsafe function. This results in napi_js_callback being called.
      let status = unsafe {
        sys::napi_call_threadsafe_function(
          self.handle.get_raw(),
          raw.cast(),
          sys::ThreadsafeFunctionCallMode::nonblocking,
        )
      };
      if status != sys::Status::napi_ok {
        // Ownership did not transfer to Node-API; reclaim and drop outside the lock.
        reclaimed = Some(unsafe { Box::from_raw(raw) });
      }
      status
    });
    drop(reclaimed);
    drop(pending);
    status == sys::Status::napi_ok
  }
}

impl<Resolver: FnOnce(Env)> Clone for JsCallback<Resolver> {
  fn clone(&self) -> Self {
    Self {
      handle: self.handle.clone(),
      _resolver: PhantomData,
    }
  }
}

unsafe extern "C" fn napi_js_finalize_cb(
  _env: sys::napi_env,
  finalize_data: *mut c_void,
  _finalize_hint: *mut c_void,
) {
  let handle = unsafe { Weak::<ThreadsafeFunctionHandle>::from_raw(finalize_data.cast()) };
  if let Some(handle) = handle.upgrade() {
    handle.with_write_aborted(|mut aborted| {
      *aborted = true;
    });
  }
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
