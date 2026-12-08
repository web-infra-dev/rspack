use std::sync::Arc;

use rustc_hash::FxHashMap as HashMap;

use crate::Subscriber;

/// An event emitted by the JavaScript side (e.g. `performance.mark`) that is
/// forwarded to the active tracer.
#[derive(Debug)]
pub struct TraceEvent {
  pub name: String,
  pub track_name: Option<String>,
  pub process_name: Option<String>,
  pub args: Option<HashMap<String, String>>,
  pub uuid: u32,
  pub ts: u64,
  pub ph: String,
  pub categories: Option<Vec<String>>,
}

/// A tracing backend that can be installed through [`crate::init`].
pub trait Tracer {
  /// Creates the subscriber and prepares the output.
  fn setup(&mut self, output: &str) -> Option<Box<dyn Subscriber>>;

  /// Writes JavaScript-originated trace events.
  fn sync_trace(&mut self, _events: Vec<TraceEvent>) {}

  fn teardown(&mut self);
}

pub(crate) type SharedWriter = Arc<std::sync::Mutex<dyn std::io::Write + Send>>;
