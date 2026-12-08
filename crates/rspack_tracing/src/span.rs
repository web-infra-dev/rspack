use std::{
  cell::{Cell, RefCell},
  fmt,
  future::Future,
  pin::Pin,
  sync::atomic::{AtomicU64, Ordering},
  task::{Context, Poll},
};

pub use real_tracing::span::Id as SpanId;

use crate::{Fields, Metadata, subscriber};

/// A span's id and metadata, as tracked on the current-span stack.
#[derive(Clone)]
struct SpanInner {
  id: SpanId,
  metadata: Metadata<'static>,
}

/// A stack entry. A span may be entered more than once; only the first entry
/// for an id is considered when walking the stack.
struct ContextId {
  inner: SpanInner,
  duplicate: bool,
}

/// The per-thread stack of entered spans.
///
/// This follows `tracing_subscriber::registry::stack::SpanStack`: entering the
/// same span multiple times pushes duplicate entries, and popping removes the
/// most recent entry with the given id instead of assuming strict LIFO order.
#[derive(Default)]
struct SpanStack {
  stack: Vec<ContextId>,
}

impl SpanStack {
  #[inline]
  fn push(&mut self, inner: SpanInner) {
    let duplicate = self.stack.iter().any(|entry| entry.inner.id == inner.id);
    if !duplicate {
      CURRENT_ID.with(|id| id.set(inner.id.clone().into_u64()));
    }
    self.stack.push(ContextId { inner, duplicate });
  }

  #[inline]
  fn pop(&mut self, expected_id: &SpanId) -> bool {
    if let Some((idx, _)) = self
      .stack
      .iter()
      .enumerate()
      .rev()
      .find(|(_, entry)| entry.inner.id == *expected_id)
    {
      let ContextId {
        inner: _,
        duplicate,
      } = self.stack.remove(idx);
      if !duplicate {
        let current = self
          .current()
          .map(|inner| inner.id.clone().into_u64())
          .unwrap_or(0);
        CURRENT_ID.with(|id| id.set(current));
      }
      return !duplicate;
    }
    false
  }

  #[inline]
  fn iter(&self) -> impl Iterator<Item = &SpanInner> {
    self
      .stack
      .iter()
      .rev()
      .filter_map(|entry| (!entry.duplicate).then_some(&entry.inner))
  }

  #[inline]
  fn current(&self) -> Option<&SpanInner> {
    self.iter().next()
  }
}

thread_local! {
  static CURRENT: RefCell<SpanStack> = RefCell::new(SpanStack::default());
  static CURRENT_ID: Cell<u64> = const { Cell::new(0) };
}

pub(crate) fn current_span_id() -> Option<SpanId> {
  CURRENT_ID.with(|id| {
    let id = id.get();
    (id != 0).then(|| SpanId::from_u64(id))
  })
}

/// A handle to a span.
///
/// The handle returned by the span macros owns the span and closes it when
/// dropped. Handles obtained from [`Span::current`] or by cloning are
/// non-owning and do not extend the span's lifetime.
pub struct Span {
  inner: Option<SpanInner>,
  owns: bool,
}

impl Clone for Span {
  fn clone(&self) -> Self {
    Self {
      inner: self.inner.clone(),
      owns: false,
    }
  }
}

impl Drop for Span {
  #[inline(never)]
  fn drop(&mut self) {
    if self.owns
      && let Some(inner) = self.inner.take()
    {
      subscriber::close(inner.id);
    }
  }
}

impl Span {
  /// Creates a disabled span.
  pub const fn none() -> Self {
    Self {
      inner: None,
      owns: false,
    }
  }

  /// Creates a span if the callsite is enabled.
  pub fn new(metadata: &Metadata<'static>, fields: &mut Fields<'_>) -> Self {
    subscriber::new_span_from_metadata(metadata, fields, None)
  }

  /// Returns the span that is currently entered on this thread, if any.
  pub fn current() -> Self {
    CURRENT.with(|stack| {
      stack
        .borrow()
        .current()
        .map_or_else(Self::none, |inner| Self {
          inner: Some(inner.clone()),
          owns: false,
        })
    })
  }

  pub(crate) fn from_parts(id: SpanId, metadata: Metadata<'static>) -> Self {
    Self {
      inner: Some(SpanInner { id, metadata }),
      owns: true,
    }
  }

  pub fn is_disabled(&self) -> bool {
    self.inner.is_none()
  }

  pub fn id(&self) -> Option<SpanId> {
    self.inner.as_ref().map(|inner| inner.id.clone())
  }

  pub fn metadata(&self) -> Option<Metadata<'static>> {
    self.inner.as_ref().map(|inner| inner.metadata)
  }

  fn do_enter(&self) {
    if let Some(inner) = &self.inner {
      CURRENT.with(|stack| stack.borrow_mut().push(inner.clone()));
      subscriber::enter(inner.id.clone());
    }
  }

  fn do_exit(&self) {
    if let Some(inner) = &self.inner {
      CURRENT.with(|stack| {
        stack.borrow_mut().pop(&inner.id);
      });
      subscriber::exit(inner.id.clone());
    }
  }

  /// Enters this span for the duration of the returned guard.
  #[inline(never)]
  pub fn enter(&self) -> Entered<'_> {
    self.do_enter();
    Entered { span: self }
  }

  /// Runs `f` inside this span.
  pub fn in_scope<T>(&self, f: impl FnOnce() -> T) -> T {
    let _guard = self.enter();
    f()
  }
}

impl fmt::Debug for Span {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match &self.inner {
      Some(inner) => f
        .debug_struct("Span")
        .field("name", &inner.metadata.name())
        .field("id", &inner.id)
        .finish(),
      None => f.write_str("Span(disabled)"),
    }
  }
}

/// Guard returned by [`Span::enter`].
pub struct Entered<'a> {
  span: &'a Span,
}

impl Drop for Entered<'_> {
  #[inline(never)]
  fn drop(&mut self) {
    self.span.do_exit();
  }
}

pin_project_lite::pin_project! {
  /// A future that enters a span every time it is polled.
  pub struct Instrumented<T> {
    #[pin]
    inner: T,
    span: Span,
  }
}

impl<T: Future> Future for Instrumented<T> {
  type Output = T::Output;

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    let this = self.project();
    if this.span.is_disabled() {
      return this.inner.poll(cx);
    }
    let _guard = this.span.enter();
    this.inner.poll(cx)
  }
}

pin_project_lite::pin_project! {
  /// A future whose span is created on the first poll, while the inner future
  /// is constructed eagerly.
  pub struct LazySpan<F, SF> {
    factory: Option<SF>,
    span: Span,
    #[pin]
    inner: F,
  }
}

/// Creates a future whose span is built on the first poll.
///
/// The span factory must not borrow values captured by `inner`.
pub fn lazy_span<F, SF>(inner: F, factory: SF) -> LazySpan<F, SF>
where
  F: Future,
  SF: FnOnce() -> Span,
{
  LazySpan {
    factory: Some(factory),
    span: Span::none(),
    inner,
  }
}

impl<F, SF> Future for LazySpan<F, SF>
where
  F: Future,
  SF: FnOnce() -> Span,
{
  type Output = F::Output;

  fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
    let this = self.project();
    if let Some(factory) = this.factory.take() {
      *this.span = factory();
    }
    let span = &mut *this.span;
    if span.is_disabled() {
      return this.inner.poll(cx);
    }
    let _guard = span.enter();
    this.inner.poll(cx)
  }
}

/// Attaches a span to a future.
pub trait Instrument: Sized {
  fn instrument(self, span: Span) -> Instrumented<Self> {
    Instrumented { inner: self, span }
  }

  fn in_current_span(self) -> Instrumented<Self> {
    self.instrument(Span::current())
  }
}

impl<T> Instrument for T {}

static NEXT_SPAN_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn enter_external(id: SpanId, metadata: Metadata<'static>) {
  CURRENT.with(|stack| {
    stack.borrow_mut().push(SpanInner {
      id: id.clone(),
      metadata,
    })
  });
  subscriber::enter(id);
}

pub(crate) fn exit_external(id: SpanId) {
  CURRENT.with(|stack| {
    stack.borrow_mut().pop(&id);
  });
  subscriber::exit(id);
}

pub(crate) fn next_span_id() -> SpanId {
  SpanId::from_u64(NEXT_SPAN_ID.fetch_add(1, Ordering::Relaxed))
}
