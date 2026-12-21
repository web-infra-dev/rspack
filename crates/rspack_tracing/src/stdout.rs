use std::{
  sync::{Arc, Mutex},
  time::{Duration, Instant},
};

use rustc_hash::FxHashMap as HashMap;
use serde_json::{Map, Value, json};

use crate::{
  Event, Field, Fields, Level, Metadata, SpanId, Subscriber, TraceEvent, Tracer, Visit, time,
  tracer::SharedWriter,
};

/// Writes JSON Lines logs.
#[derive(Default)]
pub struct StdoutTracer {
  begin_ts: u64,
  writer: Option<SharedWriter>,
}

impl Tracer for StdoutTracer {
  fn setup(&mut self, output: &str) -> Option<Box<dyn Subscriber>> {
    self.begin_ts = time::now_micros();

    let writer: SharedWriter = match output {
      "stdout" => Arc::new(Mutex::new(std::io::stdout())),
      "stderr" => Arc::new(Mutex::new(std::io::stderr())),
      path => {
        let file = std::fs::File::create(path)
          .unwrap_or_else(|e| panic!("Failed to create trace file: {path} due to {e}"));
        Arc::new(Mutex::new(file))
      }
    };

    self.writer = Some(Arc::clone(&writer));
    Some(Box::new(StdoutSubscriber {
      writer,
      spans: Mutex::new(HashMap::default()),
    }))
  }

  fn sync_trace(&mut self, events: Vec<TraceEvent>) {
    let Some(writer) = &self.writer else {
      return;
    };

    let mut pending: HashMap<u32, TraceEvent> = HashMap::default();
    for event in events {
      match event.ph.as_str() {
        "b" => {
          pending.insert(event.uuid, event);
        }
        "e" => {
          let Some(begin) = pending.remove(&event.uuid) else {
            continue;
          };
          let duration_ns = event.ts.saturating_sub(begin.ts);

          let mut fields = Map::new();
          fields.insert("message".into(), json!("close"));
          fields.insert(
            "time.busy".into(),
            json!(format!("{:.2}ms", duration_ns as f64 / 1_000_000.0)),
          );
          if let Some(args) = begin.args {
            for (key, value) in args {
              fields.insert(key, json!(value));
            }
          }

          let mut event = Map::new();
          event.insert(
            "timestamp".into(),
            json!(time::format_timestamp_micros(
              self.begin_ts + begin.ts / 1_000
            )),
          );
          event.insert("level".into(), json!("DEBUG"));
          event.insert("fields".into(), Value::Object(fields));
          event.insert("target".into(), json!("javascript"));
          if let Some(track_name) = begin.track_name {
            event.insert("span".into(), json!({ "name": track_name }));
          }
          write_json_line(writer, &Value::Object(event));
        }
        _ => {}
      }
    }

    let _ = writer.lock().expect("Failed to lock writer").flush();
  }

  fn teardown(&mut self) {
    if let Some(writer) = &self.writer {
      let _ = writer.lock().expect("Failed to lock writer").flush();
    }
  }
}

struct StdoutSubscriber {
  writer: SharedWriter,
  spans: Mutex<HashMap<SpanId, SpanState>>,
}

struct SpanState {
  name: &'static str,
  target: &'static str,
  level: Level,
  fields: Vec<(&'static str, StoredValue)>,
  parent: Option<SpanId>,
  busy_ns: u64,
  idle_ns: u64,
  last: Instant,
  entered: bool,
}

#[derive(Clone, Debug)]
enum StoredValue {
  Str(String),
  I64(i64),
  U64(u64),
  F64(f64),
  Bool(bool),
}

impl StoredValue {
  fn to_json(&self) -> Value {
    match self {
      Self::Str(value) => Value::String(value.clone()),
      Self::I64(value) => json!(value),
      Self::U64(value) => json!(value),
      Self::F64(value) => {
        if value.is_finite() {
          json!(value)
        } else {
          Value::String(value.to_string())
        }
      }
      Self::Bool(value) => json!(value),
    }
  }
}

#[derive(Default)]
struct FieldsVisitor(Vec<(&'static str, StoredValue)>);

impl FieldsVisitor {
  fn to_json(&self) -> Map<String, Value> {
    self
      .0
      .iter()
      .map(|(field, value)| ((*field).to_string(), value.to_json()))
      .collect()
  }
}

impl Visit for FieldsVisitor {
  fn record_str(&mut self, field: &Field, value: &str) {
    self
      .0
      .push((field.name(), StoredValue::Str(value.to_owned())));
  }

  fn record_i64(&mut self, field: &Field, value: i64) {
    self.0.push((field.name(), StoredValue::I64(value)));
  }

  fn record_u64(&mut self, field: &Field, value: u64) {
    self.0.push((field.name(), StoredValue::U64(value)));
  }

  fn record_f64(&mut self, field: &Field, value: f64) {
    self.0.push((field.name(), StoredValue::F64(value)));
  }

  fn record_bool(&mut self, field: &Field, value: bool) {
    self.0.push((field.name(), StoredValue::Bool(value)));
  }

  fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
    self
      .0
      .push((field.name(), StoredValue::Str(format!("{value:?}"))));
  }
}

impl Subscriber for StdoutSubscriber {
  fn event(&self, event: &mut Event<'_, '_>, parent: Option<SpanId>) {
    let metadata = event.metadata();
    let mut visitor = FieldsVisitor::default();
    event.record(&mut visitor);

    let mut event = Map::new();
    event.insert(
      "timestamp".into(),
      json!(time::format_timestamp_micros(time::now_micros())),
    );
    event.insert("level".into(), json!(metadata.level().as_str()));
    event.insert("fields".into(), Value::Object(visitor.to_json()));
    event.insert("target".into(), json!(metadata.target()));

    {
      let spans = self.spans.lock().expect("Failed to lock spans");
      if let Some(parent) = parent
        && let Some(state) = spans.get(&parent)
      {
        event.insert("span".into(), span_json(state));
        event.insert(
          "spans".into(),
          Value::Array(
            ancestor_chain(&spans, Some(parent))
              .into_iter()
              .map(span_json)
              .collect(),
          ),
        );
      }
    }

    write_json_line(&self.writer, &Value::Object(event));
  }

  fn new_span(
    &self,
    id: SpanId,
    metadata: &Metadata<'static>,
    fields: &mut Fields<'_>,
    parent: Option<SpanId>,
  ) {
    let mut visitor = FieldsVisitor::default();
    fields(&mut visitor);
    let state = SpanState {
      name: metadata.name(),
      target: metadata.target(),
      level: metadata.level(),
      fields: visitor.0,
      parent,
      busy_ns: 0,
      idle_ns: 0,
      last: Instant::now(),
      entered: false,
    };
    self
      .spans
      .lock()
      .expect("Failed to lock spans")
      .insert(id, state);
  }

  fn enter(&self, id: SpanId) {
    let mut spans = self.spans.lock().expect("Failed to lock spans");
    if let Some(state) = spans.get_mut(&id)
      && !state.entered
    {
      let now = Instant::now();
      state.idle_ns += now.duration_since(state.last).as_nanos() as u64;
      state.last = now;
      state.entered = true;
    }
  }

  fn exit(&self, id: SpanId) {
    let mut spans = self.spans.lock().expect("Failed to lock spans");
    if let Some(state) = spans.get_mut(&id)
      && state.entered
    {
      let now = Instant::now();
      state.busy_ns += now.duration_since(state.last).as_nanos() as u64;
      state.last = now;
      state.entered = false;
    }
  }

  fn close(&self, id: SpanId) {
    let Some(mut state) = self.spans.lock().expect("Failed to lock spans").remove(&id) else {
      return;
    };

    let now = Instant::now();
    if state.entered {
      state.busy_ns += now.duration_since(state.last).as_nanos() as u64;
    } else {
      state.idle_ns += now.duration_since(state.last).as_nanos() as u64;
    }

    let mut fields = Map::new();
    fields.insert("message".into(), json!("close"));
    fields.insert(
      "time.busy".into(),
      json!(format!("{:?}", Duration::from_nanos(state.busy_ns))),
    );
    fields.insert(
      "time.idle".into(),
      json!(format!("{:?}", Duration::from_nanos(state.idle_ns))),
    );
    for (key, value) in &state.fields {
      fields.insert((*key).to_string(), value.to_json());
    }

    let mut event = Map::new();
    event.insert(
      "timestamp".into(),
      json!(time::format_timestamp_micros(time::now_micros())),
    );
    event.insert("level".into(), json!(state.level.as_str()));
    event.insert("fields".into(), Value::Object(fields));
    event.insert("target".into(), json!(state.target));
    event.insert("span".into(), span_json(&state));

    {
      let spans = self.spans.lock().expect("Failed to lock spans");
      event.insert(
        "spans".into(),
        Value::Array(
          ancestor_chain(&spans, state.parent)
            .into_iter()
            .map(span_json)
            .collect(),
        ),
      );
    }

    write_json_line(&self.writer, &Value::Object(event));
  }
}

fn write_json_line(writer: &SharedWriter, value: &Value) {
  let mut writer = writer.lock().expect("Failed to lock writer");
  let _ = serde_json::to_writer(&mut *writer, value);
  let _ = writer.write_all(b"\n");
}

fn span_json(state: &SpanState) -> Value {
  let mut span = Map::new();
  span.insert("name".into(), json!(state.name));
  for (key, value) in &state.fields {
    span.insert((*key).to_string(), value.to_json());
  }
  Value::Object(span)
}

fn ancestor_chain(spans: &HashMap<SpanId, SpanState>, parent: Option<SpanId>) -> Vec<&SpanState> {
  let mut chain = Vec::new();
  let mut current = parent;
  while let Some(id) = current {
    let Some(state) = spans.get(&id) else {
      break;
    };
    chain.push(state);
    current = state.parent.clone();
  }
  chain.reverse();
  chain
}
