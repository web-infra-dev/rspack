use std::{
  cell::{Cell, OnceCell},
  fmt::Debug,
  marker::PhantomData,
  rc::Rc,
  sync::Arc,
};

use futures::channel::oneshot as promise_channel;
use napi::{
  Env, JsValue, Status, Unknown, ValueType,
  bindgen_prelude::{
    FromNapiValue, Function, JsValuesTupleIntoVec, Promise, PromiseRaw, TypeName, ValidateNapiValue,
  },
  sys::{self, napi_env, napi_value},
  threadsafe_function::{ThreadsafeFunction as RawThreadsafeFunction, ThreadsafeFunctionCallMode},
};
use oneshot::{Receiver, channel};
use rspack_error::{Error, Result};

use crate::{JsCallback, NapiErrorToRspackErrorExt};

type ErrorResolver = dyn FnOnce(Env);
type PromiseReceiver<R> = promise_channel::Receiver<napi::Result<R>>;
type PromiseHandler = dyn Fn(napi::Result<Unknown<'_>>) -> napi::Result<()>;
type RawDynTsFn =
  RawThreadsafeFunction<DynJsArgs, Unknown<'static>, DynJsArgs, Status, false, true>;

thread_local! {
  // Each Node worker has its own JS thread and env. Capture its resolver when
  // constructing a TSFN; error resolution itself can run on a Rust worker.
  static ERROR_RESOLVER: OnceCell<JsCallback<Box<ErrorResolver>>> = const { OnceCell::new() };
}

#[derive(Clone)]
struct ThreadsafeFunctionInner {
  inner: Arc<RawDynTsFn>,
  error_resolver: JsCallback<Box<ErrorResolver>>,
}

pub struct ThreadsafeFunction<T: 'static + JsValuesTupleIntoVec, R> {
  inner: ThreadsafeFunctionInner,
  _data: PhantomData<fn(T) -> R>,
}

pub struct DynThreadsafeFunction {
  inner: ThreadsafeFunctionInner,
}

struct DynJsArgs(Box<dyn DynJsArgsToVec>);

trait DynJsArgsToVec {
  fn into_vec(self: Box<Self>, env: napi_env) -> napi::Result<Vec<napi_value>>;
}

impl<T: JsValuesTupleIntoVec> DynJsArgsToVec for T {
  fn into_vec(self: Box<Self>, env: napi_env) -> napi::Result<Vec<napi_value>> {
    (*self).into_vec(env)
  }
}

impl JsValuesTupleIntoVec for DynJsArgs {
  fn into_vec(self, env: napi_env) -> napi::Result<Vec<napi_value>> {
    self.0.into_vec(env)
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R> Debug for ThreadsafeFunction<T, R> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("ThreadsafeFunction").finish_non_exhaustive()
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R> Clone for ThreadsafeFunction<T, R> {
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
      _data: PhantomData,
    }
  }
}

impl Debug for DynThreadsafeFunction {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("DynThreadsafeFunction")
      .finish_non_exhaustive()
  }
}

impl Clone for DynThreadsafeFunction {
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
    }
  }
}

unsafe impl Sync for ThreadsafeFunctionInner {}
unsafe impl Send for ThreadsafeFunctionInner {}
unsafe impl<T: 'static + JsValuesTupleIntoVec, R> Sync for ThreadsafeFunction<T, R> {}
unsafe impl<T: 'static + JsValuesTupleIntoVec, R> Send for ThreadsafeFunction<T, R> {}
unsafe impl Sync for DynThreadsafeFunction {}
unsafe impl Send for DynThreadsafeFunction {}

#[cold]
fn tsfn_call_error(status: Status) -> Error {
  rspack_error::error!("Failed to call JavaScript threadsafe function: {status:?}")
}

#[cold]
fn tsfn_closed_error() -> Error {
  rspack_error::error!("JavaScript environment closed before threadsafe function returned")
}

impl ThreadsafeFunctionInner {
  unsafe fn from_napi_value_inner(
    env: sys::napi_env,
    napi_val: sys::napi_value,
    finalize: Option<Box<dyn FnOnce() + 'static>>,
  ) -> napi::Result<Self> {
    let finalize = scopeguard::guard(finalize, |finalize| {
      if let Some(finalize) = finalize {
        finalize();
      }
    });
    let error_resolver = ERROR_RESOLVER.with(|cell| -> napi::Result<_> {
      if let Some(resolver) = cell.get() {
        return Ok(resolver.clone());
      }
      let resolver = unsafe { JsCallback::new(env)? };
      Ok(cell.get_or_init(|| resolver).clone())
    })?;
    let function = unsafe { Function::<DynJsArgs, Unknown>::from_napi_value(env, napi_val) }?;
    let inner = function
      .build_threadsafe_function::<DynJsArgs>()
      .callee_handled::<false>()
      .weak::<true>()
      .build_callback(move |ctx| {
        // napi-rs owns this closure until its TSFN finalizer drops it on the
        // JS thread. Dropping a Rust TSFN handle on a worker does not drop it.
        let _keep_finalize = &finalize;
        Ok(ctx.value)
      })?;
    Ok(Self {
      inner: Arc::new(inner),
      error_resolver,
    })
  }

  // Keep cancellation formatting and JS error resolution out of every typed
  // promise receiver. The success path never needs to construct an error.
  #[cold]
  #[inline(never)]
  async fn resolve_promise_error(
    &self,
    error: std::result::Result<napi::Error, promise_channel::Canceled>,
  ) -> Error {
    let err = error.unwrap_or_else(|e| napi::Error::new(Status::GenericFailure, e.to_string()));
    let fallback = err.to_string();
    let (tx, rx) = tokio::sync::oneshot::channel::<rspack_error::Error>();
    if !self.error_resolver.try_call(Box::new(move |env| {
      let err = err.to_rspack_error(&env);
      let _ = tx.send(err);
    })) {
      return rspack_error::error!("{fallback}");
    }
    rx.await
      .unwrap_or_else(|_| rspack_error::error!("{fallback}"))
  }

  fn call_with_return<D: 'static>(
    &self,
    args: DynJsArgs,
    convert: fn(Unknown<'_>) -> napi::Result<D>,
  ) -> Result<Receiver<Result<D>>> {
    let (tx, rx) = channel::<Result<D>>();
    let status = self.inner.call_with_return_value(
      args,
      ThreadsafeFunctionCallMode::NonBlocking,
      move |r: napi::Result<Unknown>, env| {
        let _ = tx.send(convert_return(r, &env, convert));
        Ok(())
      },
    );
    if status != Status::Ok {
      return Err(tsfn_call_error(status));
    }
    Ok(rx)
  }

  async fn call_with_sync<T, R>(&self, value: T) -> Result<R>
  where
    T: 'static + JsValuesTupleIntoVec,
    R: 'static + FromNapiValue,
  {
    let rx = self.call_with_return(DynJsArgs(Box::new(value)), convert_callback_value::<R>)?;
    await_tsfn_receiver(rx).await
  }

  async fn call_with_promise<T, R>(&self, value: T) -> Result<R>
  where
    T: 'static + JsValuesTupleIntoVec,
    R: 'static + FromNapiValue,
  {
    let rx = self.call_with_return(DynJsArgs(Box::new(value)), receive_promise::<R>)?;
    self.await_promise(rx).await
  }

  // The arguments were already sent. Share both receiver waits and rejection
  // handling across all argument types with the same return type.
  #[inline(never)]
  async fn await_promise<R>(&self, rx: Receiver<Result<PromiseReceiver<R>>>) -> Result<R> {
    let promise = await_tsfn_receiver(rx).await?;
    // Rejection and cancellation both resolve on the JS thread. Keep one
    // await point for the resolver in each typed promise future.
    let error = match promise.await {
      Ok(Ok(value)) => return Ok(value),
      Ok(Err(error)) => Ok(error),
      Err(canceled) => Err(canceled),
    };
    Err(self.resolve_promise_error(error).await)
  }
}

fn convert_callback_value<R: FromNapiValue>(value: Unknown<'_>) -> napi::Result<R> {
  let raw = value.value();
  // SAFETY: Both callback paths give us a live value in its originating JS env.
  unsafe { R::from_napi_value(raw.env, raw.value) }
}

// Keep conversion separate from the type-specific channel send and drop
// paths so callbacks returning values of the same layout can share it.
#[inline(never)]
fn convert_return<D>(
  result: napi::Result<Unknown<'_>>,
  env: &Env,
  convert: fn(Unknown<'_>) -> napi::Result<D>,
) -> Result<D> {
  match result {
    Err(err) => Err(err.to_rspack_error(env)),
    Ok(value) => convert(value).map_err(|err| pretty_type_error(value, err)),
  }
}

// Keep conversion on the JS thread. Only the typed value or the rejection
// crosses the channel. Both handlers share a single sender, even for thenables.
fn receive_promise<R: 'static + FromNapiValue>(
  value: Unknown<'_>,
) -> napi::Result<PromiseReceiver<R>> {
  let promise = PromiseRaw::from_unknown(value)?;
  let (tx, rx) = promise_channel::channel();
  let sender = Cell::new(Some(tx));
  attach_promise_handlers(
    promise,
    Rc::new(move |result| {
      // Conversion failures must reject the chained promise so catch sees them.
      let result = match result {
        Ok(value) => Ok(convert_callback_value::<R>(value)?),
        Err(error) => Err(error),
      };
      if let Some(tx) = sender.take() {
        let _ = tx.send(result);
      }
      Ok(())
    }),
  )?;
  Ok(rx)
}

// Share the code for registering both N-API callbacks across all return types.
fn attach_promise_handlers(
  promise: PromiseRaw<'_, Unknown<'_>>,
  settle: Rc<PromiseHandler>,
) -> napi::Result<()> {
  let resolve = Rc::clone(&settle);
  promise
    .then(move |ctx| resolve(Ok(ctx.value)))?
    .catch(move |ctx| settle(Err(napi::Error::from_unknown_without_coercion(ctx.value))))?;
  Ok(())
}

async fn await_tsfn_receiver<D>(rx: Receiver<Result<D>>) -> Result<D> {
  rx.await.map_err(|_| tsfn_closed_error())?
}

impl<T: 'static + JsValuesTupleIntoVec, R> FromNapiValue for ThreadsafeFunction<T, R> {
  unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<Self> {
    Ok(Self {
      inner: unsafe { ThreadsafeFunctionInner::from_napi_value_inner(env, napi_val, None)? },
      _data: PhantomData,
    })
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R> ThreadsafeFunction<T, R> {
  /// Runs `finalize` on the owning JS thread when N-API finalizes the TSFN, or
  /// during construction if it fails. The callback may own thread-local data;
  /// it must not retain the TSFN itself and prevent its finalization.
  /// The callback must not panic, since finalization runs through N-API.
  ///
  /// # Safety
  /// `env` and `napi_val` must be valid on the calling JS thread.
  pub unsafe fn from_napi_value_with_finalize(
    env: sys::napi_env,
    napi_val: sys::napi_value,
    finalize: impl FnOnce() + 'static,
  ) -> napi::Result<Self> {
    Ok(Self {
      inner: unsafe {
        ThreadsafeFunctionInner::from_napi_value_inner(env, napi_val, Some(Box::new(finalize)))?
      },
      _data: PhantomData,
    })
  }
}

impl FromNapiValue for DynThreadsafeFunction {
  unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<Self> {
    Ok(Self {
      inner: unsafe { ThreadsafeFunctionInner::from_napi_value_inner(env, napi_val, None)? },
    })
  }
}

impl DynThreadsafeFunction {
  /// Runs `finalize` on the owning JS thread when N-API finalizes the TSFN, or
  /// during construction if it fails. The callback may own thread-local data;
  /// it must not retain the TSFN itself and prevent its finalization.
  /// The callback must not panic, since finalization runs through N-API.
  ///
  /// # Safety
  /// `env` and `napi_val` must be valid on the calling JS thread.
  pub unsafe fn from_napi_value_with_finalize(
    env: sys::napi_env,
    napi_val: sys::napi_value,
    finalize: impl FnOnce() + 'static,
  ) -> napi::Result<Self> {
    Ok(Self {
      inner: unsafe {
        ThreadsafeFunctionInner::from_napi_value_inner(env, napi_val, Some(Box::new(finalize)))?
      },
    })
  }

  /// Call the JS function.
  #[inline]
  pub fn call_with_sync<T, R>(&self, value: T) -> impl Future<Output = Result<R>>
  where
    T: 'static + JsValuesTupleIntoVec,
    R: 'static + FromNapiValue,
  {
    self.inner.call_with_sync(value)
  }

  /// Call the JS function.
  /// If `Promise<T>` is returned, it will be awaited and its value `T` will be returned.
  /// Otherwise, an [napi::Error] is returned.
  #[inline]
  pub fn call_with_promise<T, R>(&self, value: T) -> impl Future<Output = Result<R>>
  where
    T: 'static + JsValuesTupleIntoVec,
    R: 'static + FromNapiValue,
  {
    self.inner.call_with_promise(value)
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R: 'static + FromNapiValue> ThreadsafeFunction<T, R> {
  /// Call the JS function.
  #[inline]
  pub fn call_with_sync(&self, value: T) -> impl Future<Output = Result<R>> {
    self.inner.call_with_sync(value)
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R: 'static + FromNapiValue>
  ThreadsafeFunction<T, Promise<R>>
{
  /// Call the JS function.
  /// If `Promise<T>` is returned, it will be awaited and its value `T` will be returned.
  /// Otherwise, an [napi::Error] is returned.
  #[inline]
  pub fn call_with_promise(&self, value: T) -> impl Future<Output = Result<R>> {
    self.inner.call_with_promise(value)
  }
}

impl<T: 'static + JsValuesTupleIntoVec, R> ValidateNapiValue for ThreadsafeFunction<T, R> {}

impl ValidateNapiValue for DynThreadsafeFunction {}

impl<T: 'static + JsValuesTupleIntoVec, R> TypeName for ThreadsafeFunction<T, R> {
  fn type_name() -> &'static str {
    "ThreadsafeFunction"
  }

  fn value_type() -> napi::ValueType {
    ValueType::Function
  }
}

impl TypeName for DynThreadsafeFunction {
  fn type_name() -> &'static str {
    "ThreadsafeFunction"
  }

  fn value_type() -> napi::ValueType {
    ValueType::Function
  }
}

fn pretty_type_error(return_value: Unknown, error: napi::Error) -> rspack_error::Error {
  let expected_type = match error.status {
    Status::ObjectExpected => "object",
    Status::StringExpected => "string",
    Status::FunctionExpected => "function",
    Status::NumberExpected => "number",
    Status::BooleanExpected => "boolean",
    Status::ArrayExpected => "Array",
    Status::BigintExpected => "bigint",
    Status::DateExpected => "Date",
    Status::ArrayBufferExpected => "ArrayBuffer",
    _ => return rspack_error::error!("{}", error),
  };
  let reason = match return_value.get_type() {
    Ok(return_value_type) => {
      let return_value_type_str = match return_value_type {
        ValueType::Undefined => "undefined",
        ValueType::Null => "null",
        ValueType::Boolean => "boolean",
        ValueType::Number => "number",
        ValueType::String => "string",
        ValueType::Symbol => "symbol",
        ValueType::Object => "object",
        ValueType::Function => "function",
        ValueType::External => "external",
        ValueType::BigInt => "bigint",
        _ => "unknown",
      };
      format!(
        "TypeError: Expected return a '{expected_type}' value, but received `{return_value_type_str}`"
      )
    }
    Err(_) => format!("TypeError: Expected return a '{expected_type}' value"),
  };
  rspack_error::error!(reason)
}

#[cfg(allocative)]
impl<T: 'static + JsValuesTupleIntoVec, R> rspack_allocative::Allocative
  for ThreadsafeFunction<T, R>
{
  fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
    let mut visitor = visitor.enter_self(self);
    visitor.visit_field(rspack_allocative::Key::new("inner"), &self.inner.inner);
    // PhantomData owns no T/R values.
    visitor.exit();
  }
}
#[cfg(allocative)]
impl rspack_allocative::Allocative for DynThreadsafeFunction {
  fn visit<'a, 'b: 'a>(&self, visitor: &'a mut rspack_allocative::Visitor<'b>) {
    let mut visitor = visitor.enter_self(self);
    visitor.visit_field(rspack_allocative::Key::new("inner"), &self.inner.inner);
    visitor.exit();
  }
}
