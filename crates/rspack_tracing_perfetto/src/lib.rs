// Modified base on https://github.com/csmoe/tracing-perfetto
// 1. use micromegas_perfetto to avoid manually updating the perfetto proto file
// 2. use Custom-scoped slices to manage custom scope
// `rspack_allocative::root` expands to `#[ctor]`, which allows `unsafe_code` internally.
#![cfg_attr(not(allocative), forbid(unsafe_code))]
use std::{
  io::Write,
  sync::{Arc, Mutex},
  time::Instant,
};

pub use bytes::BytesMut;
use idl_helpers::{DebugAnnotations, create_event, create_track_descriptor, unique_uuid};
pub use micromegas_perfetto::protos::{self as idl};
pub use prost;
use prost::Message;
use rustc_hash::FxHashMap as HashMap;
use tracing::{Event, Field, Fields, Metadata, SpanId, Subscriber, TraceEvent, Tracer, Visit};

use crate::idl_helpers::create_scope_sliced_packet;

pub mod idl_helpers;
static DEFAULT_PROCESS_NAME: &str = "Rspack Build Overall";
static DEFAULT_THREAD_NAME: &str = "Main Phase";
static JAVASCRIPT_ANALYSIS_TRACK: &str = "JavaScript Analysis";

type SharedWriter = Arc<Mutex<dyn Write + Send>>;

pub struct PerfettoSpanState {
  pub track_descriptor: Option<idl::TrackDescriptor>,
  pub trace: idl::Trace,
  pub metadata: Metadata<'static>,
  pub parent: Option<SpanId>,
}

/// A `Subscriber` that records spans as perfetto's
/// `TYPE_SLICE_BEGIN`/`TYPE_SLICE_END`, and events as `TYPE_INSTANT`.
pub struct PerfettoLayer {
  sequence_id: SequenceId,
  writer: SharedWriter,
  config: Config,
  start: Instant,
  spans: Mutex<HashMap<SpanId, PerfettoSpanState>>,
}

impl PerfettoLayer {
  pub fn new(writer: SharedWriter) -> Self {
    Self {
      sequence_id: SequenceId::new(0),
      writer,
      config: Config::default(),
      start: Instant::now(),
      spans: Mutex::new(HashMap::default()),
    }
  }

  pub fn get_ts(&self) -> u64 {
    self.start.elapsed().as_nanos() as u64
  }

  /// Configures whether or not spans/events should be recorded with their metadata and fields.
  pub fn with_debug_annotations(mut self, value: bool) -> Self {
    self.config.debug_annotations = value;
    self
  }

  // flush tracing to disk
  pub fn flush(&self) {
    let _ = self.writer.lock().expect("Failed to lock writer").flush();
  }

  fn write_log(&self, mut log: idl::Trace, track_descriptor: Option<idl::TrackDescriptor>) {
    let mut buf = BytesMut::new();
    let mut packet = idl::TracePacket::default();
    if let Some(track_descriptor) = track_descriptor {
      packet.data = Some(idl::trace_packet::Data::TrackDescriptor(track_descriptor));
    }
    log.packet.insert(1, packet);

    let Ok(_) = log.encode(&mut buf) else {
      return;
    };
    let _ = self
      .writer
      .lock()
      .expect("Failed to lock writer")
      .write_all(&buf);
  }

  fn inherited_track_descriptor(
    spans: &HashMap<SpanId, PerfettoSpanState>,
    parent: Option<SpanId>,
  ) -> Option<idl::TrackDescriptor> {
    parent
      .and_then(|parent| spans.get(&parent))
      .and_then(|state| state.track_descriptor.clone())
  }
}

impl Subscriber for PerfettoLayer {
  fn event(&self, event: &mut Event<'_, '_>, parent: Option<SpanId>) {
    let enabled = self.config.filter.is_none_or(|filter| {
      let mut visitor = PerfettoVisitor::new(filter);
      event.record(&mut visitor);
      visitor.perfetto
    });

    if !enabled {
      return;
    }

    let mut user_track_name = None;
    let mut user_process_name = None;
    let mut visitor = TrackNameVisitor {
      user_track_name: &mut user_track_name,
      user_process_name: &mut user_process_name,
    };
    event.record(&mut visitor);

    let inherited_track_descriptor = {
      let spans = self.spans.lock().expect("Failed to lock spans");
      Self::inherited_track_descriptor(&spans, parent)
    };

    let (custom_scope_packet, process_uuid) = create_scope_sliced_packet(
      user_process_name.unwrap_or_else(|| DEFAULT_PROCESS_NAME.to_string()),
    );
    let event_track_descriptor = user_track_name
      .map(|name| create_track_descriptor(unique_uuid(), Some(process_uuid), Some(name)))
      .or(inherited_track_descriptor)
      .unwrap_or_else(|| {
        create_track_descriptor(unique_uuid(), Some(process_uuid), Some(DEFAULT_THREAD_NAME))
      });
    let metadata = event.metadata();
    let location = Some(metadata.file()).zip(Some(metadata.line()));
    // Default event names are left empty by the macro so that no per-callsite
    // name string is emitted; build the tracing-compatible name here instead.
    let event_name = if metadata.name().is_empty() {
      format!("event {}:{}", metadata.file(), metadata.line())
    } else {
      metadata.name().to_string()
    };

    let mut debug_annotations = DebugAnnotations::default();

    if self.config.debug_annotations {
      event.record(&mut debug_annotations);
    }
    let uuid = unique_uuid();
    let track_event = create_event(
      uuid,
      Some(&event_name),
      location,
      debug_annotations,
      Some(idl::track_event::Type::Instant),
    );

    let packet = idl::TracePacket {
      timestamp: Some(self.get_ts()),
      optional_trusted_packet_sequence_id: Some(
        idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(
          self.sequence_id.get() as _,
        ),
      ),
      data: Some(idl::trace_packet::Data::TrackEvent(track_event)),
      ..Default::default()
    };
    let trace = idl::Trace {
      packet: custom_scope_packet
        .into_iter()
        .chain(std::iter::once(packet))
        .collect(),
    };
    self.write_log(trace, Some(event_track_descriptor));
  }

  fn new_span(
    &self,
    id: SpanId,
    metadata: &Metadata<'static>,
    fields: &mut Fields<'_>,
    parent: Option<SpanId>,
  ) {
    let enabled = self.config.filter.is_none_or(|filter| {
      let mut visitor = PerfettoVisitor::new(filter);
      fields(&mut visitor);
      visitor.perfetto
    });

    if !enabled {
      return;
    }

    let mut debug_annotations = DebugAnnotations::default();
    if self.config.debug_annotations {
      fields(&mut debug_annotations);
    }

    let mut packet: idl::TracePacket = idl::TracePacket::default();

    let inherited_track_descriptor = {
      let spans = self.spans.lock().expect("Failed to lock spans");
      Self::inherited_track_descriptor(&spans, parent.clone())
    };

    let mut user_track_name = None;
    let mut user_process_name = None;
    let mut visitor = TrackNameVisitor {
      user_track_name: &mut user_track_name,
      user_process_name: &mut user_process_name,
    };
    fields(&mut visitor);

    let (custom_scope_packet, process_uuid) = create_scope_sliced_packet(
      user_process_name.unwrap_or_else(|| DEFAULT_PROCESS_NAME.to_string()),
    );

    let span_track_descriptor = user_track_name
      .map(|name| create_track_descriptor(unique_uuid(), Some(process_uuid), Some(name)))
      .or(inherited_track_descriptor)
      .unwrap_or_else(|| {
        create_track_descriptor(unique_uuid(), Some(process_uuid), Some(DEFAULT_THREAD_NAME))
      });

    let final_uuid = span_track_descriptor.uuid();

    let event = create_event(
      final_uuid,
      Some(metadata.name()),
      Some(metadata.file()).zip(Some(metadata.line())),
      debug_annotations,
      Some(idl::track_event::Type::SliceBegin),
    );
    packet.data = Some(idl::trace_packet::Data::TrackEvent(event));
    packet.timestamp = Some(self.get_ts());
    packet.trusted_pid = Some(std::process::id() as _);
    packet.optional_trusted_packet_sequence_id = Some(
      idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(
        self.sequence_id.get() as _,
      ),
    );

    let span_state = PerfettoSpanState {
      track_descriptor: Some(span_track_descriptor),
      trace: idl::Trace {
        packet: custom_scope_packet
          .into_iter()
          .chain(std::iter::once(packet))
          .collect(),
      },
      metadata: *metadata,
      parent,
    };
    self
      .spans
      .lock()
      .expect("Failed to lock spans")
      .insert(id, span_state);
  }

  fn close(&self, id: SpanId) {
    let Some(mut span_state) = self.spans.lock().expect("Failed to lock spans").remove(&id) else {
      return;
    };

    let debug_annotations = DebugAnnotations::default();

    let track_uuid = span_state
      .track_descriptor
      .as_ref()
      .map(|d| d.uuid())
      .expect("should have a track descriptor");

    let mut packet = idl::TracePacket::default();
    let meta = span_state.metadata;
    let event = create_event(
      track_uuid,
      Some(meta.name()),
      Some(meta.file()).zip(Some(meta.line())),
      debug_annotations,
      Some(idl::track_event::Type::SliceEnd),
    );
    packet.data = Some(idl::trace_packet::Data::TrackEvent(event));
    packet.timestamp = Some(self.get_ts());
    packet.trusted_pid = Some(std::process::id() as _);
    packet.optional_trusted_packet_sequence_id = Some(
      idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(
        self.sequence_id.get() as _,
      ),
    );

    span_state.trace.packet.push(packet);
    self.write_log(span_state.trace, span_state.track_descriptor);
  }
}

struct SequenceId(u64);

impl SequenceId {
  fn new(n: u64) -> Self {
    Self(n)
  }

  fn get(&self) -> u64 {
    self.0
  }
}

struct TrackNameVisitor<'a> {
  user_track_name: &'a mut Option<String>,
  user_process_name: &'a mut Option<String>,
}

impl Visit for TrackNameVisitor<'_> {
  fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}

  fn record_str(&mut self, field: &Field, value: &str) {
    if field.name() == "perfetto.track_name" {
      *self.user_track_name = Some(value.to_string());
    }
    if field.name() == "perfetto.process_name" {
      *self.user_process_name = Some(value.to_string());
    }
  }
}

struct PerfettoVisitor {
  perfetto: bool,
  filter: fn(&str) -> bool,
}

impl PerfettoVisitor {
  fn new(filter: fn(&str) -> bool) -> PerfettoVisitor {
    Self {
      filter,
      perfetto: false,
    }
  }

  fn check(&mut self, field: &Field) {
    if (self.filter)(field.name()) {
      self.perfetto = true;
    }
  }
}

impl Visit for PerfettoVisitor {
  fn record_debug(&mut self, field: &Field, _value: &dyn std::fmt::Debug) {
    self.check(field);
  }
  fn record_str(&mut self, field: &Field, _value: &str) {
    self.check(field);
  }
  fn record_i64(&mut self, field: &Field, _value: i64) {
    self.check(field);
  }
  fn record_u64(&mut self, field: &Field, _value: u64) {
    self.check(field);
  }
  fn record_f64(&mut self, field: &Field, _value: f64) {
    self.check(field);
  }
  fn record_bool(&mut self, field: &Field, _value: bool) {
    self.check(field);
  }
}

#[derive(Default)]
struct Config {
  debug_annotations: bool,
  filter: Option<fn(&str) -> bool>,
}

macro_rules! impl_record {
  ($method:ident, $type:ty, $value_variant:ident) => {
    fn $method(&mut self, field: &Field, value: $type) {
      let mut annotation = idl::DebugAnnotation::default();
      annotation.name_field = Some(idl::debug_annotation::NameField::Name(
        field.name().to_string(),
      ));
      annotation.value = Some(idl::debug_annotation::Value::$value_variant(value.into()));
      self.annotations.push(annotation);
    }
  };
  ($method:ident, $type:ty, $value_variant:ident, $conversion:expr) => {
    fn $method(&mut self, field: &Field, value: $type) {
      let mut annotation = idl::DebugAnnotation::default();
      annotation.name_field = Some(idl::debug_annotation::NameField::Name(
        field.name().to_string(),
      ));
      annotation.value = Some(idl::debug_annotation::Value::$value_variant($conversion(
        value,
      )));
      self.annotations.push(annotation);
    }
  };
}

impl Visit for DebugAnnotations {
  impl_record!(record_bool, bool, BoolValue);
  impl_record!(record_str, &str, StringValue, String::from);
  impl_record!(record_f64, f64, DoubleValue);
  impl_record!(record_i64, i64, IntValue);
  impl_record!(record_u64, u64, IntValue, |v: u64| v as i64);

  fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
    let annotation = idl::DebugAnnotation {
      name_field: Some(idl::debug_annotation::NameField::Name(
        field.name().to_string(),
      )),
      value: Some(idl::debug_annotation::Value::StringValue(format!(
        "{value:?}"
      ))),
      ..Default::default()
    };
    self.annotations.push(annotation);
  }
}

#[derive(Default)]
pub struct PerfettoTracer {
  track_state: HashMap<u32, (idl::TrackDescriptor, idl::Trace)>,
  event_id_map: HashMap<u32, u64>,
  writer: Option<SharedWriter>,
}

fn to_debug_annotation(map: Option<HashMap<String, String>>) -> DebugAnnotations {
  let mut annotations = DebugAnnotations::default();
  if let Some(map) = map {
    for (key, value) in map {
      let annotation = idl::DebugAnnotation {
        name_field: Some(idl::debug_annotation::NameField::Name(key)),
        value: Some(idl::debug_annotation::Value::LegacyJsonValue(value)),
        ..Default::default()
      };

      annotations.annotations.push(annotation);
    }
  }
  annotations
}

impl PerfettoTracer {
  fn write_log(&mut self, log: &mut idl::Trace, track_descriptor: Option<idl::TrackDescriptor>) {
    let mut buf = BytesMut::new();
    if let Some(track_descriptor) = track_descriptor {
      let packet = idl::TracePacket {
        data: Some(idl::trace_packet::Data::TrackDescriptor(track_descriptor)),
        ..Default::default()
      };

      log.packet.insert(0, packet);
    }

    let Ok(_) = log.encode(&mut buf) else {
      return;
    };
    if let Some(writer) = &self.writer {
      let _ = writer
        .lock()
        .expect("Failed to lock writer")
        .write_all(&buf);
    }
  }
}

impl Tracer for PerfettoTracer {
  fn setup(&mut self, output: &str) -> Option<Box<dyn Subscriber>> {
    let trace_file = std::fs::File::create(output)
      .unwrap_or_else(|e| panic!("failed to create trace file: {output} due to {e}"));
    let writer: SharedWriter = Arc::new(Mutex::new(trace_file));
    self.writer = Some(Arc::clone(&writer));
    let layer = PerfettoLayer::new(writer).with_debug_annotations(true);
    Some(Box::new(layer))
  }

  fn teardown(&mut self) {
    if let Some(writer) = &self.writer {
      let _ = writer.lock().expect("Failed to lock writer").flush();
    }
  }

  fn sync_trace(&mut self, events: Vec<TraceEvent>) {
    for event in events {
      if event.ph == "b" {
        let (javascript_scoped_descriptor, parent_uuid) = create_scope_sliced_packet(
          event
            .process_name
            .unwrap_or_else(|| JAVASCRIPT_ANALYSIS_TRACK.to_string()),
        );
        let mut packet = idl::TracePacket::default();
        let span_track_descriptor =
          create_track_descriptor(unique_uuid(), Some(parent_uuid), event.track_name);
        let final_uuid = span_track_descriptor.uuid();
        let debug_annotations = to_debug_annotation(event.args);
        let mut track_event = create_event(
          final_uuid,
          Some(&event.name),
          None,
          debug_annotations,
          Some(idl::track_event::Type::SliceBegin),
        );
        track_event.categories = event.categories.unwrap_or_default();
        packet.data = Some(idl::trace_packet::Data::TrackEvent(track_event));
        packet.timestamp = Some(event.ts);

        packet.optional_trusted_packet_sequence_id =
          Some(idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(2 as _));
        self.track_state.insert(
          event.uuid,
          (
            span_track_descriptor,
            idl::Trace {
              packet: javascript_scoped_descriptor
                .into_iter()
                .chain(std::iter::once(packet))
                .collect(),
            },
          ),
        );
      } else if event.ph == "e" {
        if let Some((desc, mut trace)) = self.track_state.remove(&event.uuid) {
          let mut packet = idl::TracePacket::default();
          let uuid = desc.uuid();
          let debug_annotations = to_debug_annotation(event.args);
          let mut track_event = create_event(
            uuid,
            Some(&event.name),
            None,
            debug_annotations,
            Some(idl::track_event::Type::SliceEnd),
          );
          track_event.categories = event.categories.unwrap_or_default();
          packet.data = Some(idl::trace_packet::Data::TrackEvent(track_event));
          packet.timestamp = Some(event.ts);
          packet.optional_trusted_packet_sequence_id = Some(
            idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(0 as _),
          );
          trace.packet.push(packet);
          self.write_log(&mut trace, Some(desc));
        }
      } else if event.ph == "P" || event.ph == "X" {
        let uuid = self
          .event_id_map
          .entry(event.uuid)
          .or_insert_with(unique_uuid);
        let event_track_descriptor = create_track_descriptor(*uuid, None, event.track_name);
        let final_uuid = event_track_descriptor.uuid();
        let mut packet = idl::TracePacket::default();
        let debug_annotations = to_debug_annotation(event.args);
        let mut track_event = create_event(
          final_uuid,
          Some(&event.name),
          None,
          debug_annotations,
          Some(idl::track_event::Type::Instant),
        );
        track_event.categories = event.categories.unwrap_or_default();
        packet.data = Some(idl::trace_packet::Data::TrackEvent(track_event));
        packet.timestamp = Some(event.ts);

        packet.optional_trusted_packet_sequence_id =
          Some(idl::trace_packet::OptionalTrustedPacketSequenceId::TrustedPacketSequenceId(2 as _));

        let mut trace = idl::Trace {
          packet: vec![packet],
        };
        self.write_log(&mut trace, Some(event_track_descriptor));
      }
    }
  }
}
