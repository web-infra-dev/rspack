use std::sync::{
  Once, OnceLock,
  atomic::{AtomicBool, Ordering},
};

use real_tracing::field::Visit;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
  Event, Fields, Level, Metadata, STATIC_MAX_LEVEL, Span, SpanId, StaticFields,
  level::{LevelFilter, level_from_u8},
  span::{self, next_span_id},
};

/// Backend that receives events and span lifecycle notifications.
pub trait Subscriber: Send + Sync + 'static {
  /// Called for every enabled event. `parent` is the span entered on the
  /// dispatching thread, if any.
  fn event(&self, event: &mut Event<'_, '_>, parent: Option<SpanId>);

  /// Called when a span is created. The subscriber owns any state associated
  /// with `id` until [`Subscriber::close`] is called.
  fn new_span(
    &self,
    id: SpanId,
    metadata: &Metadata<'static>,
    fields: &mut Fields<'_>,
    parent: Option<SpanId>,
  );

  fn enter(&self, _id: SpanId) {}

  fn exit(&self, _id: SpanId) {}

  /// Called when the owning [`Span`] handle for `id` is dropped.
  fn close(&self, _id: SpanId) {}
}

static SUBSCRIBER: OnceLock<Box<dyn Subscriber>> = OnceLock::new();
static FILTER: OnceLock<crate::Filter> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static BRIDGE: Once = Once::new();

/// Installs the global subscriber and filter.
///
/// The first call wins; later calls are ignored. Calling it again after
/// [`disable`] re-enables dispatch with the previously installed filter.
pub fn init(subscriber: Box<dyn Subscriber>, filter: crate::Filter) {
  let _ = SUBSCRIBER.set(subscriber);
  let _ = FILTER.set(filter);
  ENABLED.store(true, Ordering::Release);
  install_bridge();
  real_tracing::callsite::rebuild_interest_cache();
}

/// Disables dispatch while keeping the subscriber installed, so spans created
/// before the call can still close cleanly.
pub fn disable() {
  ENABLED.store(false, Ordering::Release);
  real_tracing::callsite::rebuild_interest_cache();
}

/// Installs the real `tracing` subscriber bridge, which forwards events and
/// spans emitted by external crates into this crate's subscriber interface.
pub fn install_bridge() {
  BRIDGE.call_once(|| {
    let _ = tracing_subscriber::registry()
      .with(crate::bridge::BridgeLayer)
      .try_init();
  });
}

/// Cheap check that only considers the static max level and the most verbose
/// level any filter directive can enable.
///
/// Target matching is applied by [`dispatch_event`] and [`new_span`] after
/// field values have been built.
#[inline]
pub fn active(level: Level) -> bool {
  level <= STATIC_MAX_LEVEL && level <= LevelFilter::current()
}

/// Returns whether the installed filter accepts `level` for `target`.
#[inline]
pub(crate) fn filter_enabled(level: Level, target: &str) -> bool {
  ENABLED.load(Ordering::Relaxed)
    && FILTER
      .get()
      .is_some_and(|filter| filter.enabled(level, target))
}

#[inline]
fn subscriber() -> Option<&'static dyn Subscriber> {
  SUBSCRIBER.get().map(Box::as_ref)
}

/// The most verbose level the installed filter can enable.
pub(crate) fn max_level_hint() -> LevelFilter {
  if !ENABLED.load(Ordering::Acquire) {
    return LevelFilter::OFF;
  }
  FILTER
    .get()
    .map_or(LevelFilter::OFF, crate::Filter::max_level_filter)
}

/// Dispatches an event from packed string lengths, level, and line.
///
/// `packed` layout: name.len (8) | target.len (12) << 8 | file.len (12) << 20 |
/// fields.len (8) << 32 | level (8) << 40 | line (16) << 48.
///
/// # Safety
///
/// `name_ptr`, `target_ptr`, and `file_ptr` must point to valid UTF-8 for the
/// lengths encoded in `packed`, and the strings must live for the duration of
/// the call. `fields` must point to a valid [`StaticFields`] value that lives
/// for the duration of the call, and `packed` must have been produced by the
/// macro.
#[doc(hidden)]
pub unsafe fn dispatch_event_packed<'a>(
  name_ptr: *const u8,
  target_ptr: *const u8,
  file_ptr: *const u8,
  fields: *const StaticFields<'a>,
  packed: u64,
  parent: Option<SpanId>,
) {
  let level = level_from_u8(packed as u8);
  let target_len = ((packed >> 16) & 0xfff) as usize;
  // SAFETY: the pointers and lengths come from `&str` values that the macro
  // checked before packing.
  let target =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(target_ptr, target_len)) };
  if !filter_enabled(level, target) {
    return;
  }
  let name_len = ((packed >> 8) & 0xff) as usize;
  let file_len = ((packed >> 28) & 0xfff) as usize;
  let line = ((packed >> 48) & 0xffff) as u32;
  // SAFETY: same as above.
  let name =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len)) };
  let file =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(file_ptr, file_len)) };
  let fields = unsafe { &*fields };
  if let Some(subscriber) = subscriber() {
    let metadata = Metadata::new(name, target, level, file, line);
    let parent = parent.or_else(span::current_span_id);
    let mut fields_fn = |visitor: &mut dyn Visit| fields.record(visitor);
    let mut event = Event::new(&metadata, &mut fields_fn);
    subscriber.event(&mut event, parent);
  }
}

/// Creates a span from packed string lengths, level, and line.
///
/// # Safety
///
/// `name_ptr`, `target_ptr`, and `file_ptr` must point to valid UTF-8 for the
/// lengths encoded in `packed`, and the strings must be `'static` because the
/// span stores them in its metadata. `fields` must point to a valid
/// [`StaticFields`] value that lives for the duration of the call, and
/// `packed` must have been produced by the macro.
#[doc(hidden)]
pub unsafe fn new_span_packed<'a>(
  name_ptr: *const u8,
  target_ptr: *const u8,
  file_ptr: *const u8,
  fields: *const StaticFields<'a>,
  packed: u64,
  parent: Option<SpanId>,
) -> Span {
  let level = level_from_u8(packed as u8);
  let target_len = ((packed >> 16) & 0xfff) as usize;
  // SAFETY: the pointers and lengths come from `&str` values that the macro
  // checked before packing.
  let target =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(target_ptr, target_len)) };
  if !filter_enabled(level, target) {
    return Span::none();
  }
  let name_len = ((packed >> 8) & 0xff) as usize;
  let file_len = ((packed >> 28) & 0xfff) as usize;
  let line = ((packed >> 48) & 0xffff) as u32;
  // SAFETY: same as above.
  let name =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len)) };
  let file =
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(file_ptr, file_len)) };
  let fields = unsafe { &*fields };
  let metadata = Metadata::new(name, target, level, file, line);
  new_span_enabled(&metadata, &mut |visitor| fields.record(visitor), parent)
}

pub fn dispatch_event<'a>(
  name: &'static str,
  target: &'static str,
  level: Level,
  file: &'static str,
  line: u32,
  fields: &mut Fields<'a>,
  parent: Option<SpanId>,
) {
  if !active(level) || !filter_enabled(level, target) {
    return;
  }
  if let Some(subscriber) = subscriber() {
    let metadata = Metadata::new(name, target, level, file, line);
    let parent = parent.or_else(span::current_span_id);
    let mut event = Event::new(&metadata, fields);
    subscriber.event(&mut event, parent);
  }
}

pub fn new_span(
  name: &'static str,
  target: &'static str,
  level: Level,
  file: &'static str,
  line: u32,
  fields: &mut Fields<'_>,
  parent: Option<SpanId>,
) -> Span {
  if !active(level) || !filter_enabled(level, target) {
    return Span::none();
  }
  let metadata = Metadata::new(name, target, level, file, line);
  new_span_enabled(&metadata, fields, parent)
}

pub(crate) fn new_span_from_metadata(
  metadata: &Metadata<'static>,
  fields: &mut Fields<'_>,
  parent: Option<SpanId>,
) -> Span {
  if !active(metadata.level()) {
    return Span::none();
  }
  new_span_after_level_check(metadata, fields, parent)
}

/// The caller has already checked `active` at the call site.
#[inline]
pub fn new_span_after_level_check(
  metadata: &Metadata<'static>,
  fields: &mut Fields<'_>,
  parent: Option<SpanId>,
) -> Span {
  if !filter_enabled(metadata.level(), metadata.target()) {
    return Span::none();
  }
  new_span_enabled(metadata, fields, parent)
}

#[inline]
fn new_span_enabled(
  metadata: &Metadata<'static>,
  fields: &mut Fields<'_>,
  parent: Option<SpanId>,
) -> Span {
  let Some(subscriber) = subscriber() else {
    return Span::none();
  };
  let id = next_span_id();
  let parent = parent.or_else(span::current_span_id);
  subscriber.new_span(id.clone(), metadata, fields, parent);
  Span::from_parts(id, *metadata)
}

pub(crate) fn enter(id: SpanId) {
  if let Some(subscriber) = subscriber() {
    subscriber.enter(id);
  }
}

pub(crate) fn exit(id: SpanId) {
  if let Some(subscriber) = subscriber() {
    subscriber.exit(id);
  }
}

pub(crate) fn close(id: SpanId) {
  if let Some(subscriber) = subscriber() {
    subscriber.close(id);
  }
}
