use std::{cell::RefCell, fmt::Display, hash::Hash};

use napi::{
  Env,
  bindgen_prelude::{FromNapiValue, Object, Reference, ToNapiValue, WeakReference},
  sys,
};
use rustc_hash::FxHashMap;

#[cold]
#[inline(never)]
fn gc_error_impl(context: &dyn Display, target: &'static str) -> napi::Error {
  napi::Error::from_reason(format!(
    "{context}. The {target} has been garbage collected by JavaScript."
  ))
}

/// Thread-local registry mapping keys to weak references of JS-owned N-API class instances.
///
/// Every method clones the `WeakReference<T>` and drops the internal `RefCell` borrow before
/// invoking N-API functions or user closures, preventing re-entrant borrow panics if GC or
/// finalizers run during the call.
pub(crate) struct WeakRefRegistry<K, T: 'static> {
  target: &'static str,
  refs: RefCell<FxHashMap<K, WeakReference<T>>>,
}

impl<K, T: 'static> WeakRefRegistry<K, T> {
  pub(crate) fn new(target: &'static str) -> Self {
    Self {
      target,
      refs: RefCell::new(FxHashMap::default()),
    }
  }

  pub(crate) fn gc_error(&self, context: &dyn Display) -> napi::Error {
    gc_error_impl(context, self.target)
  }
}

impl<K: Eq + Hash, T: 'static> WeakRefRegistry<K, T> {
  pub(crate) fn insert(&self, key: K, weak: WeakReference<T>) {
    self.refs.borrow_mut().insert(key, weak);
  }

  pub(crate) fn remove(&self, key: &K) -> Option<WeakReference<T>> {
    self.refs.borrow_mut().remove(key)
  }

  #[inline(never)]
  pub(crate) fn get(&self, key: &K) -> Option<WeakReference<T>> {
    self.refs.borrow().get(key).cloned()
  }

  pub(crate) fn find(&self, mut predicate: impl FnMut(&T) -> bool) -> Option<WeakReference<T>> {
    self
      .refs
      .borrow()
      .values()
      .find(|reference| reference.get().is_some_and(&mut predicate))
      .cloned()
  }

  #[inline]
  pub(crate) fn with_ref<R>(&self, key: &K, f: impl FnOnce(&T) -> R) -> Option<R> {
    let weak = self.get(key)?;
    weak.get().map(f)
  }

  #[inline]
  pub(crate) fn with_ref_or_err<R, D: Display>(
    &self,
    key: &K,
    context: impl FnOnce() -> D,
    f: impl FnOnce(&T) -> napi::Result<R>,
  ) -> napi::Result<R> {
    self
      .with_ref(key, f)
      .ok_or_else(|| self.gc_error(&context()))?
  }

  #[inline]
  pub(crate) fn with_mut<R>(&self, key: &K, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let mut weak = self.get(key)?;
    weak.get_mut().map(f)
  }

  #[inline]
  pub(crate) fn with_mut_or_err<R, D: Display>(
    &self,
    key: &K,
    context: impl FnOnce() -> D,
    f: impl FnOnce(&mut T) -> napi::Result<R>,
  ) -> napi::Result<R> {
    self
      .with_mut(key, f)
      .ok_or_else(|| self.gc_error(&context()))?
  }

  pub(crate) fn upgrade(&self, env: &Env, key: &K) -> napi::Result<Option<Reference<T>>> {
    let Some(weak) = self.get(key) else {
      return Ok(None);
    };
    weak.upgrade(*env)
  }

  pub(crate) fn upgrade_or_err<D: Display>(
    &self,
    env: &Env,
    key: &K,
    context: impl FnOnce() -> D,
  ) -> napi::Result<Reference<T>> {
    self
      .upgrade(env, key)?
      .ok_or_else(|| self.gc_error(&context()))
  }

  pub(crate) fn get_object<'env>(
    &self,
    env: &'env Env,
    key: &K,
  ) -> napi::Result<Option<Object<'env>>> {
    let Some(weak) = self.get(key) else {
      return Ok(None);
    };
    let Some(_owner) = weak.upgrade(*env)? else {
      return Ok(None);
    };
    let raw = unsafe { ToNapiValue::to_napi_value(env.raw(), weak)? };
    Ok(Some(Object::from_raw(env.raw(), raw)))
  }

  pub(crate) fn get_object_or_err<'env, D: Display>(
    &self,
    env: &'env Env,
    key: &K,
    context: impl FnOnce() -> D,
  ) -> napi::Result<Object<'env>> {
    self
      .get_object(env, key)?
      .ok_or_else(|| self.gc_error(&context()))
  }

  /// Return the existing JS object for `key` if it is still alive; otherwise construct a new
  /// instance via `create`, register its weak reference, and return the newly created JS value.
  ///
  /// # Safety
  /// Must be called on the owning JS thread with a valid `napi_env`.
  pub(crate) unsafe fn get_or_create_napi_value(
    &self,
    env: sys::napi_env,
    key: K,
    create: impl FnOnce() -> T,
  ) -> napi::Result<sys::napi_value>
  where
    T: ToNapiValue,
    Reference<T>: FromNapiValue,
  {
    if let Some(weak) = self.get(&key)
      && let Some(_owner) = weak.upgrade(Env::from_raw(env))?
    {
      return unsafe { ToNapiValue::to_napi_value(env, weak) };
    }

    let instance = create();
    let napi_value = unsafe { ToNapiValue::to_napi_value(env, instance)? };
    let reference: Reference<T> = unsafe { Reference::from_napi_value(env, napi_value)? };
    self.insert(key, reference.downgrade());
    Ok(napi_value)
  }
}
