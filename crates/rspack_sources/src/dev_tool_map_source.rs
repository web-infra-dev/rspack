use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  sync::{Arc, Mutex, OnceLock},
};

use bytes_str::BytesStr;

use crate::{
  MapOptions, Source, SourceMap, SourceValue,
  helpers::{Chunks, RawRopeChunks, StreamChunks},
  source_map::is_all_none,
};

#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
pub(crate) struct MapData {
  pub(crate) map: SourceMap,
  version: String,
  ignore_list: Option<String>,
  size: OnceLock<usize>,
}

// The serialized length is a cache, not part of the source's identity.
impl PartialEq for MapData {
  fn eq(&self, other: &Self) -> bool {
    self.map == other.map
  }
}
impl Eq for MapData {}

impl Hash for MapData {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.map.hash(state);
  }
}

/// A complete external source map JSON asset emitted by DevTool. Retains its
/// original SourceMap instead of another complete JSON string.
///
/// Content APIs serialize on demand; streaming APIs borrow fragments without
/// flattening the JSON asset. RCH wraps edited JSON in ReplaceSource without retaining a flat string.
/// The JSON asset itself has no source map.
#[derive(Clone)]
#[cfg_attr(feature = "allocative", derive(rspack_allocative::Allocative))]
pub struct DevToolMapSource(Arc<MapData>);

impl DevToolMapSource {
  /// Create a JSON source map asset.
  pub fn new(map: SourceMap) -> Self {
    let version = map.version.to_string();
    let ignore_list = map
      .ignore_list()
      .map(|list| simd_json::to_string(list).expect("serialize ignoreList"));
    let data = MapData {
      map,
      version,
      ignore_list,
      size: OnceLock::new(),
    };
    Self(Arc::new(data))
  }

  pub(crate) fn original_map(&self) -> &SourceMap {
    &self.0.map
  }
}

struct CountingWriter<W> {
  inner: W,
  written: usize,
}

impl<W: Write> Write for CountingWriter<W> {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    let n = self.inner.write(bytes)?;
    self.written += n;
    Ok(n)
  }

  fn flush(&mut self) -> io::Result<()> {
    self.inner.flush()
  }
}

enum Part<'a> {
  Raw(&'a str),
  String(&'a str),
  Strings(&'a [BytesStr]),
  SourcesContent(&'a [Option<BytesStr>]),
}

impl MapData {
  fn json_bytes(&self) -> Vec<u8> {
    // Concurrent assets already serialize in parallel. Give at most one of them
    // extra workers and temporary buffers, without making others queue for Rayon.
    static PARALLEL_MAP: Mutex<()> = Mutex::new(());

    let (capacity, content_bytes) = self.map.json_size_hint_and_content_len();
    let mut out = Vec::with_capacity(capacity);
    if content_bytes >= MIN_PARALLEL_BYTES
      && self.map.sources_content().len() > 1
      && rayon::current_num_threads() > 1
      && let Ok(_permit) = PARALLEL_MAP.try_lock()
    {
      // Reuse the same field order and omission rules as the rope representation.
      for part in self.json_parts() {
        match part {
          Part::Raw(s) => out.extend_from_slice(s.as_bytes()),
          Part::String(s) => simd_json::to_writer(&mut out, s).expect("serialize map string"),
          Part::Strings(items) => {
            simd_json::to_writer(&mut out, items).expect("serialize map array")
          }
          Part::SourcesContent(items) => write_sources_content(&mut out, items, content_bytes),
        }
      }
    } else {
      self.map.write_json(&mut out).expect("serialize source map");
    }
    let _ = self.size.set(out.len());
    out
  }

  fn size(&self) -> usize {
    *self.size.get_or_init(|| {
      self
        .write_counted(io::sink())
        .expect("count map JSON bytes")
    })
  }

  fn write_counted(&self, inner: impl Write) -> io::Result<usize> {
    let mut writer = CountingWriter { inner, written: 0 };
    self.map.write_json(&mut writer as &mut dyn Write)?;
    Ok(writer.written)
  }

  fn json_parts(&self) -> impl Iterator<Item = Part<'_>> {
    use Part::{Raw, String};

    fn string_field<'a>(
      key: &'static str,
      value: Option<&'a str>,
    ) -> impl Iterator<Item = Part<'a>> {
      value.into_iter().flat_map(move |s| [Raw(key), String(s)])
    }

    let map = &self.map;
    let sources_content = (!is_all_none(&map.sources_content)).then(|| {
      [
        Raw(",\"sourcesContent\":"),
        Part::SourcesContent(map.sources_content()),
      ]
    });
    [Raw("{\"version\":"), Raw(&self.version)]
      .into_iter()
      .chain(string_field(",\"file\":", map.file.as_deref()))
      .chain([Raw(",\"sources\":"), Part::Strings(map.sources())])
      .chain(sources_content.into_iter().flatten())
      .chain([Raw(",\"names\":"), Part::Strings(map.names())])
      .chain([Raw(",\"mappings\":"), String(&map.mappings)])
      .chain(string_field(",\"sourceRoot\":", map.source_root.as_deref()))
      .chain(string_field(",\"debugId\":", map.debug_id.as_deref()))
      .chain(
        self
          .ignore_list
          .as_deref()
          .into_iter()
          .flat_map(|s| [Raw(",\"ignoreList\":"), Raw(s)]),
      )
      .chain([Raw("}")])
  }
}

const MIN_PARALLEL_BYTES: usize = 256 * 1024;
const BYTES_PER_TASK: usize = 1024 * 1024;
const TARGET_BATCH_BYTES: usize = 4 * 1024 * 1024;

// Only split between entries. Each worker can use the same JSON string escaping
// as the serial writer, including for empty strings and missing source contents.
fn write_entries(out: &mut Vec<u8>, entries: &[Option<BytesStr>]) {
  for (i, entry) in entries.iter().enumerate() {
    if i != 0 {
      out.push(b',');
    }
    simd_json::to_writer(&mut *out, entry).expect("serialize source content");
  }
}

fn chunks_by_bytes(
  values: &[Option<BytesStr>],
  target: usize,
) -> impl Iterator<Item = &[Option<BytesStr>]> {
  let mut size = 0;
  values.split_inclusive(move |value| {
    size += value.as_ref().map_or(4, |s| s.len() + 2) + 1;
    if size < target {
      return false;
    }
    size = 0;
    true
  })
}

fn write_sources_content(out: &mut Vec<u8>, values: &[Option<BytesStr>], bytes: usize) {
  // Size the work from the whole map. Splitting a small map across every
  // available thread costs more in scheduling and copies than it saves.
  let tasks = bytes
    .div_ceil(BYTES_PER_TASK)
    .max(2)
    .min(rayon::current_num_threads());
  // Limit the temporary JSON in flight independently of the pool size.
  let target = bytes.min(TARGET_BATCH_BYTES).div_ceil(tasks);
  let mut buffers = Vec::new();
  let mut rest = Vec::new();
  out.push(b'[');
  for (i, batch) in chunks_by_bytes(values, TARGET_BATCH_BYTES).enumerate() {
    if i != 0 {
      out.push(b',');
    }
    let mut chunks = chunks_by_bytes(batch, target);
    let first = chunks.next().expect("nonempty source content batch");
    rest.clear();
    rest.extend(chunks);
    if rest.is_empty() {
      write_entries(out, first);
      continue;
    }
    buffers.resize_with(rest.len(), Vec::new);
    rayon::in_place_scope(|scope| {
      let owner = rayon::current_thread_index();
      for (scratch, &chunk) in buffers.iter_mut().zip(&rest) {
        scratch.clear();
        // Only the last entry can overshoot the target. Write a very large
        // source directly instead of duplicating it in a temporary buffer.
        if chunk
          .last()
          .and_then(Option::as_ref)
          .is_some_and(|s| s.len() > TARGET_BATCH_BYTES)
        {
          continue;
        }
        scope.spawn(move |_| {
          // When other assets occupy the pool, write unclaimed chunks directly
          // into the final buffer below rather than allocating a temporary copy.
          if rayon::current_thread_index() != owner {
            scratch.reserve(target + target / 10);
            write_entries(scratch, chunk);
          }
        });
      }
      write_entries(out, first);
    });
    for (scratch, &chunk) in buffers.iter().zip(&rest) {
      out.push(b',');
      if scratch.is_empty() {
        write_entries(out, chunk);
      } else {
        out.extend_from_slice(scratch);
      }
    }
  }
  out.push(b']');
}

fn needs_escape(b: u8) -> bool {
  b < 32 || b == b'"' || b == b'\\'
}

// Return the high bit of each matching byte, with byte 0 in the lowest lane.
// Masking each lane to 7 bits prevents these additions carrying into its neighbor.
fn escape_mask(word: u64) -> u64 {
  const LOW: u64 = u64::from_le_bytes([0x7f; 8]);
  let zero = |v: u64| !(((v & LOW) + LOW) | v);
  let control = !(((word & LOW) + u64::from_le_bytes([0x60; 8])) | word);
  (control
    | zero(word ^ u64::from_le_bytes([b'"'; 8]))
    | zero(word ^ u64::from_le_bytes([b'\\'; 8])))
    & !LOW
}

fn quoted_json<'a>(value: &'a str, on_chunk: &mut dyn FnMut(&'a str)) {
  // Match simd_json's compact spelling while borrowing all unescaped text.
  const CONTROLS: [&str; 32] = [
    "\\u0000", "\\u0001", "\\u0002", "\\u0003", "\\u0004", "\\u0005", "\\u0006", "\\u0007", "\\b",
    "\\t", "\\n", "\\u000b", "\\f", "\\r", "\\u000e", "\\u000f", "\\u0010", "\\u0011", "\\u0012",
    "\\u0013", "\\u0014", "\\u0015", "\\u0016", "\\u0017", "\\u0018", "\\u0019", "\\u001a",
    "\\u001b", "\\u001c", "\\u001d", "\\u001e", "\\u001f",
  ];
  on_chunk("\"");
  let mut start = 0;
  let mut emit_escape = |i: usize, byte: u8| {
    let escape = match byte {
      b'"' => "\\\"",
      b'\\' => "\\\\",
      _ => CONTROLS[usize::from(byte)],
    };
    if start < i {
      on_chunk(&value[start..i]);
    }
    on_chunk(escape);
    start = i + 1;
  };
  for (i, chunk) in value.as_bytes().chunks(64).enumerate() {
    // A fixed-width reduction vectorizes. Most mappings and long spans of code
    // have no escapes; leave these spans borrowed, even across block boundaries.
    if let Ok(block) = <&[u8; 64]>::try_from(chunk)
      && block
        .iter()
        .fold(0u8, |mask, &b| mask | u8::from(needs_escape(b)))
        == 0
    {
      continue;
    }
    let base = i * 64;
    let (words, tail) = chunk.as_chunks::<8>();
    for (j, word) in words.iter().enumerate() {
      let mut mask = escape_mask(u64::from_le_bytes(*word));
      while mask != 0 {
        let lane = mask.trailing_zeros() as usize / 8;
        emit_escape(base + j * 8 + lane, word[lane]);
        mask &= mask - 1;
      }
    }
    for (j, &b) in tail.iter().enumerate() {
      if needs_escape(b) {
        emit_escape(base + words.len() * 8 + j, b);
      }
    }
  }
  if start < value.len() {
    on_chunk(&value[start..]);
  }
  on_chunk("\"");
}

impl Source for DevToolMapSource {
  fn mapped(&self) -> bool {
    false
  }

  fn source(&self) -> SourceValue<'_> {
    let json = self.0.map.to_json();
    let _ = self.0.size.set(json.len());
    SourceValue::String(Cow::Owned(json))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    fn array<'a>(items: impl Iterator<Item = Option<&'a str>>, on_chunk: &mut dyn FnMut(&'a str)) {
      on_chunk("[");
      for (i, item) in items.enumerate() {
        if i != 0 {
          on_chunk(",");
        }
        match item {
          Some(s) => quoted_json(s, on_chunk),
          None => on_chunk("null"),
        }
      }
      on_chunk("]");
    }

    for part in self.0.json_parts() {
      match part {
        Part::Raw(s) => on_chunk(s),
        Part::String(value) => quoted_json(value, on_chunk),
        Part::Strings(values) => array(values.iter().map(|s| Some(s.as_str())), on_chunk),
        Part::SourcesContent(values) => array(values.iter().map(Option::as_deref), on_chunk),
      }
    }
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    Cow::Owned(self.0.json_bytes())
  }

  fn size(&self) -> usize {
    self.0.size()
  }

  fn map(&self, _: &MapOptions) -> Option<SourceMap> {
    None
  }

  fn to_writer(&self, writer: &mut dyn Write) -> io::Result<()> {
    if self.0.size.get().is_some() {
      return self.0.map.write_json(writer);
    }
    let written = self.0.write_counted(writer)?;
    let _ = self.0.size.set(written);
    Ok(())
  }
}

impl PartialEq for DevToolMapSource {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
  }
}
impl Eq for DevToolMapSource {}

impl Hash for DevToolMapSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "DevToolMapSource".hash(state);
    self.0.hash(state);
  }
}

impl std::fmt::Debug for DevToolMapSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("DevToolMapSource")
      .field("size", &self.size())
      .field("sources", &self.original_map().sources().len())
      .finish()
  }
}

impl StreamChunks for DevToolMapSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(RawRopeChunks(self))
  }
}
