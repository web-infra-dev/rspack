use std::cell::RefCell;

use napi::bindgen_prelude::BigInt;
use napi_derive::napi;
#[cfg(feature = "perfetto")]
use rspack_tracing_perfetto::PerfettoTracer;
use rspack_util::tracing_preset::{
  TRACING_ALL_PRESET, TRACING_BENCH_TARGET, TRACING_OVERVIEW_PRESET,
};
use rustc_hash::FxHashMap as HashMap;
use tracing::{Filter, StdoutTracer, TraceEvent, Tracer};

thread_local! {
  static GLOBAL_TRACE_STATE: RefCell<TraceState> = const { RefCell::new(TraceState::Uninitialized) };
}

#[napi(object)]
#[derive(Debug)]
pub struct RawTraceEvent {
  // event name
  pub name: String,
  // separate track name
  pub track_name: Option<String>,
  // separate group sliced name
  pub process_name: Option<String>,
  // extra debug arguments
  pub args: Option<HashMap<String, String>>,
  // track_uuid
  pub uuid: u32,
  // timestamp relative to the tracer start, in nanoseconds
  pub ts: BigInt,
  // chrome trace event ph
  pub ph: String,
  // category
  pub categories: Option<Vec<String>>,
}

#[derive(Default)]
enum TraceState {
  /// uninitialized
  Uninitialized,
  /// initialized and turned on
  On(Box<dyn Tracer>),
  /// initialized but turned off
  #[default]
  Off,
}

pub(super) fn register_global_trace(
  filter: String,
  layer: String,
  output: String,
) -> anyhow::Result<()> {
  let filter = match filter.as_str() {
    "OVERVIEW" => TRACING_OVERVIEW_PRESET,
    "ALL" => TRACING_ALL_PRESET,
    "BENCH" => TRACING_BENCH_TARGET,
    _ => filter.as_str(),
  };
  GLOBAL_TRACE_STATE.with(|state| {
    let mut state = state.borrow_mut();
    if let TraceState::Uninitialized = *state {
      let supported_layers = if cfg!(feature = "perfetto") {
        "'logger', 'perfetto'"
      } else {
        "'logger'"
      };
      let mut tracer: Box<dyn Tracer> = match layer.as_str() {
        "logger" => Box::new(StdoutTracer::default()),
        #[cfg(feature = "perfetto")]
        "perfetto" => Box::new(PerfettoTracer::default()),
        #[cfg(not(feature = "perfetto"))]
        "perfetto" => anyhow::bail!(
          "Perfetto trace layer is not enabled in this build. Use `RSPACK_TRACE_LAYER=logger` or build with the `perfetto` feature."
        ),
        _ => anyhow::bail!(
          "Unexpected layer: {layer}, supported layers: {supported_layers}"
        ),
      };
      if let Some(subscriber) = tracer.setup(&output) {
        let filter = Filter::parse(filter).unwrap_or_else(|_| {
          panic!(
            "Parse tracing directive syntax failed, for details about the directive syntax you could refer https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives"
          )
        });
        tracing::init(subscriber, filter);
        *state = TraceState::On(tracer);
      };
    }
    Ok(())
  })
}

/// only the first call would take effect, the following calls would be ignored
pub(super) fn cleanup_global_trace() {
  GLOBAL_TRACE_STATE.with(|state| {
    let mut state = state.borrow_mut();
    match *state {
      TraceState::Uninitialized => {
        panic!("Global trace is not initialized, please call register_global_trace first");
      }
      TraceState::Off => {
        // do nothing, already cleaned up
      }
      TraceState::On(ref mut tracer) => {
        tracer.teardown();
        tracing::disable();
        *state = TraceState::Off;
      }
    }
  });
}

/// sync Node.js event to Rust side
pub(super) fn sync_trace_event(events: Vec<RawTraceEvent>) {
  use std::borrow::BorrowMut;
  GLOBAL_TRACE_STATE.with(|state| {
    let mut state = state.borrow_mut();
    if let TraceState::On(tracer) = &mut **state.borrow_mut() {
      tracer.sync_trace(
        events
          .into_iter()
          .map(|event| TraceEvent {
            name: event.name,
            track_name: event.track_name,
            process_name: event.process_name,
            args: event.args.map(|args| args.into_iter().collect()),
            uuid: event.uuid,
            ts: event.ts.get_u64().1,
            ph: event.ph,
            categories: event.categories,
          })
          .collect(),
      );
    }
  });
}
