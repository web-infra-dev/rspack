//! Lightweight tracing facade for Rspack.
//!
//! Rspack's own macros and backends use the lightweight [`Subscriber`]
//! interface in this crate. A bridge layer is installed on the real `tracing`
//! dispatcher so events emitted by external crates are forwarded into the same
//! subscriber, keeping the `tracing` ecosystem interoperable without generating
//! a static `Metadata` per Rspack callsite.
//!
//! Rspack crates import this crate under the name `tracing`:
//!
//! ```toml
//! tracing = { package = "rspack_tracing", workspace = true }
//! ```
//!
//! so existing `tracing::` call sites keep working without source changes.

mod bridge;
mod event;
mod field;
mod filter;
mod level;
mod macros;
mod metadata;
mod span;
mod stdout;
mod subscriber;
mod time;
mod tracer;

pub use event::Event;
pub use field::{Fields, StaticFields, debug, display};
pub use filter::{Filter, ParseError};
pub use level::{Level, LevelFilter, STATIC_MAX_LEVEL};
pub use metadata::Metadata;
pub use real_tracing::field::{Field, Value, Visit};
pub use rspack_macros::instrument;
pub use span::{Entered, Instrument, Instrumented, Span, SpanId};
pub use stdout::StdoutTracer;
pub use subscriber::{Subscriber, disable, init, install_bridge};
pub use tracer::{TraceEvent, Tracer};

#[doc(hidden)]
pub mod __private {
  pub use crate::{
    field::{StaticFields, debug, display},
    level::level_to_u8,
    span::lazy_span,
    subscriber::{
      active, dispatch_event, dispatch_event_packed, new_span, new_span_after_level_check,
      new_span_packed,
    },
  };
}
