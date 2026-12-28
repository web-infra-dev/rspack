use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  ops::Range,
  sync::{Arc, Mutex, OnceLock},
};

use bytes_str::BytesStr;
use simd_json::prelude::{BaseGenerator, generator::WriterGenerator};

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

/// One independent search region for lowercase hex hashes of at least eight bytes.
pub enum MapJsonFragment<'a> {
  /// Translate match offsets in nondecreasing byte order.
  Direct {
    text: &'a str,
    position: &'a mut dyn FnMut(usize) -> usize,
  },
  /// An escape may extend a hex run. Search this string in its serialized form.
  Escaped {
    offset: usize,
    write: &'a dyn Fn(&mut dyn Write) -> io::Result<()>,
  },
}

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

  /// Visit JSON fields in output order, caching the exact serialized size.
  pub fn visit_json_fragments(&self, mut visit: impl FnMut(MapJsonFragment<'_>)) {
    use MapJsonFragment::{Direct, Escaped};

    let mut offset = 0;
    self.0.visit_json(|part| {
      match part {
        Fragment::Raw(s) => {
          visit(Direct {
            text: s,
            position: &mut |i| offset + i,
          });
          offset += s.len();
        }
        Fragment::String(s) => {
          let bytes = s.as_bytes();
          let mut direct = true;
          let (prefix, extra) = count_escapes(bytes, &mut direct);
          offset += 1; // opening quote
          if !direct {
            // The first escape starts with a backslash, so a hex match
            // cannot cross it. Keep a long clean prefix out of the stream.
            let split = prefix
              + bytes[prefix..]
                .iter()
                .position(|&b| needs_escape(b))
                .expect("a control escape requires escaping");
            let (clean, rest) = s.split_at(split);
            if !clean.is_empty() {
              visit(Direct {
                text: clean,
                position: &mut |i| offset + i,
              });
            }
            visit(Escaped {
              offset: offset + split,
              write: &|mut out| WriterGenerator::new(&mut out).write_string_content(rest),
            });
          } else if extra == 0 {
            visit(Direct {
              text: s,
              position: &mut |i| offset + i,
            });
          } else {
            // No need to revisit the escape-free prefix, even for dense matches.
            let mut last = prefix;
            let mut escaped = 0;
            visit(Direct {
              text: s,
              position: &mut |i| {
                if i > last && escaped < extra {
                  escaped += count_escapes(&bytes[last..i], &mut direct).1;
                  last = i;
                }
                offset + i + escaped
              },
            });
          }
          offset += s.len() + extra + 1; // closing quote
        }
      }
    });
    let _ = self.0.size.set(offset);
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

  fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
    self.inner.write_all(bytes)?;
    self.written += bytes.len();
    Ok(())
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

enum Fragment<'a> {
  Raw(&'a str),
  String(&'a str),
}

impl MapData {
  fn visit_json<'a>(&'a self, mut visit: impl FnMut(Fragment<'a>)) {
    use Fragment::{Raw, String};

    fn array<'a>(
      items: impl Iterator<Item = Option<&'a str>>,
      visit: &mut impl FnMut(Fragment<'a>),
    ) {
      visit(Raw("["));
      for (i, item) in items.enumerate() {
        if i != 0 {
          visit(Raw(","));
        }
        match item {
          Some(s) => visit(String(s)),
          None => visit(Raw("null")),
        }
      }
      visit(Raw("]"));
    }

    for part in self.json_parts() {
      match part {
        Part::Raw(s) => visit(Raw(s)),
        Part::String(value) => visit(String(value)),
        Part::Strings(values) => array(values.iter().map(|s| Some(s.as_str())), &mut visit),
        Part::SourcesContent(values) => array(values.iter().map(Option::as_deref), &mut visit),
      }
    }
  }

  fn json_bytes(self: &Arc<Self>) -> Vec<u8> {
    // RealContentHash may have already counted the exact bytes while scanning.
    let content_bytes = self.map.sources_content_len();
    let capacity = self
      .size
      .get()
      .copied()
      .unwrap_or_else(|| self.map.json_size_hint_with_content_len(content_bytes));
    let mut out = Vec::with_capacity(capacity);
    if content_bytes >= MIN_PARALLEL_BYTES
      && self.map.sources_content().len() > 1
      && rayon::current_num_threads() > 1
    {
      // Reuse the same field order and omission rules as the rope representation.
      for part in self.json_parts() {
        match part {
          Part::Raw(s) => out.extend_from_slice(s.as_bytes()),
          Part::String(s) => simd_json::to_writer(&mut out, s).expect("serialize map string"),
          Part::Strings(items) => {
            simd_json::to_writer(&mut out, items).expect("serialize map array")
          }
          Part::SourcesContent(_) => write_sources_content(&mut out, self, content_bytes),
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
const SCRATCH_BUDGET: usize = 4 * 1024 * 1024;

// Commas belong to the following entry, independent of where a worker stops.
fn write_entry(out: &mut impl Write, values: &[Option<BytesStr>], i: usize) {
  if i != 0 {
    out.write_all(b",").expect("write separator");
  }
  simd_json::to_writer(out, &values[i]).expect("serialize source content");
}

struct WorkerChunk {
  bytes: Vec<u8>,
  next: usize,
  // Byte offset in the original string if the worker stopped before its closing quote.
  offset: Option<usize>,
}

fn write_worker_chunk(
  values: &[Option<BytesStr>],
  range: Range<usize>,
  capacity: usize,
) -> WorkerChunk {
  let mut bytes = vec![0; capacity];
  let mut tail = &mut bytes[..];
  let mut next = range.start;
  let mut offset = None;
  'entries: while next < range.end && tail.len() >= 5 {
    // Each UTF-8 byte can expand to at most six bytes (\u00xx). Write
    // ordinary entries, including ",null", in one call whenever possible.
    let Some(value) = values[next]
      .as_deref()
      .filter(|s| s.len() > (tail.len() - 3) / 6)
    else {
      write_entry(&mut tail, values, next);
      next += 1;
      continue;
    };
    // Feed the same SIMD writer bounded UTF-8 spans without a sizing pass.
    tail.write_all(b",\"").expect("open source content");
    let mut rest = value;
    while !rest.is_empty() {
      let end = rest.floor_char_boundary((tail.len() - 1) / 6);
      if end == 0 {
        offset = Some(value.len() - rest.len());
        break 'entries;
      }
      WriterGenerator::new(&mut tail)
        .write_string_content(&rest[..end])
        .expect("serialize source content");
      rest = &rest[end..];
    }
    tail.write_all(b"\"").expect("close source content");
    next += 1;
  }
  let written = capacity - tail.len();
  bytes.truncate(written);
  WorkerChunk {
    bytes,
    next,
    offset,
  }
}

// Keep entries intact. A single entry may be larger than the target.
fn chunks_by_bytes(
  values: &[Option<BytesStr>],
  target: usize,
) -> impl Iterator<Item = (Range<usize>, usize)> {
  let mut start = 0;
  std::iter::from_fn(move || {
    let mut bytes = 0;
    let mut end = start;
    for entry in &values[start..] {
      let len = entry.as_ref().map_or(4, |s| s.len() + 2) + 1;
      if end > start && bytes + len > target {
        break;
      }
      bytes += len;
      end += 1;
    }
    let range = start..end;
    start = end;
    (!range.is_empty()).then_some((range, bytes))
  })
}

fn write_sources_content(out: &mut Vec<u8>, data: &Arc<MapData>, bytes: usize) {
  // Concurrent assets already serialize in parallel. Give at most one of them
  // extra workers and temporary buffers, without making others queue for Rayon.
  static PARALLEL_MAP: Mutex<()> = Mutex::new(());

  let values = data.map.sources_content();
  let tasks = bytes
    .div_ceil(BYTES_PER_TASK)
    .max(2)
    .min(rayon::current_num_threads());
  let target = bytes.min(SCRATCH_BUDGET).div_ceil(tasks);
  let share = SCRATCH_BUDGET / (tasks - 1);
  let mut chunks = chunks_by_bytes(values, target).peekable();
  let mut pending = Vec::new();
  let mut serial_from = values.len();
  out.push(b'[');
  'batches: while let Some((first, _)) = chunks.next() {
    let mut remaining = SCRATCH_BUDGET;
    let mut permit = None;
    for _ in 1..tasks {
      let Some((range, size)) = chunks.next_if(|&(_, size)| size + size / 10 <= remaining) else {
        break;
      };
      // Only reserve the workers once a chunk fits the scratch budget.
      if permit.is_none() {
        let Ok(guard) = PARALLEL_MAP.try_lock() else {
          serial_from = first.start;
          break 'batches;
        };
        permit = Some(guard);
      }
      // Use spare budget for escaping, up to twice the unescaped size.
      let capacity = share.clamp(size + size / 10, size * 2).min(remaining);
      remaining -= capacity;
      let result = Arc::new(OnceLock::new());
      pending.push((range.clone(), Arc::clone(&result)));
      let map = Arc::downgrade(data);
      rayon::spawn(move || {
        result.get_or_init(|| {
          let map = map.upgrade()?;
          Some(write_worker_chunk(
            map.map.sources_content(),
            range,
            capacity,
          ))
        });
      });
    }
    for i in first {
      write_entry(out, values, i);
    }
    // The caller can be outside Rayon. Claim work that hasn't started instead
    // of waiting for the pool. Queued jobs retain no source text or buffers.
    let mut used_worker = false;
    for (range, result) in &pending {
      // Keep the completed prefix even if escaping filled the scratch buffer.
      let mut start = range.start;
      if let Some(chunk) = result.get_or_init(|| None) {
        used_worker |= !chunk.bytes.is_empty();
        out.extend_from_slice(&chunk.bytes);
        start = chunk.next;
        if let Some(offset) = chunk.offset {
          let value = values[start].as_deref().expect("partially written string");
          WriterGenerator::new(out)
            .write_string_content(&value[offset..])
            .expect("finish source content");
          out.push(b'"');
          start += 1;
        }
      }
      for i in start..range.end {
        write_entry(out, values, i);
      }
    }
    // Avoid queueing further batches if no worker contributed to this one.
    if !used_worker && let Some((last, _)) = pending.last() {
      serial_from = last.end;
      break;
    }
    pending.clear();
  }
  for i in serial_from..values.len() {
    write_entry(out, values, i);
  }
  out.push(b']');
}

#[expect(
  clippy::needless_bitwise_bool,
  reason = "Keep comparisons eager for vectorization"
)]
fn needs_escape(b: u8) -> bool {
  (b < 32) | (b == b'"') | (b == b'\\')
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

fn needs_escape_in_block(block: &[u8; 64]) -> bool {
  block
    .iter()
    .fold(0u8, |mask, &b| mask | u8::from(needs_escape(b)))
    != 0
}

// Return the length of the leading escape-free blocks and the total number
// of extra JSON bytes. Only matches after that prefix need a second count.
fn count_escapes(bytes: &[u8], direct: &mut bool) -> (usize, usize) {
  // Count at most 64 bytes at a time so both reductions can vectorize.
  #[expect(
    clippy::needless_bitwise_bool,
    reason = "Keep comparisons eager for vectorization"
  )]
  fn count(block: &[u8]) -> (usize, bool) {
    let mut total = 0u8;
    let mut special = false;
    for &b in block {
      total += u8::from(needs_escape(b));
      special |= (b < 32) & (b != b'\t') & (b != b'\n') & (b != b'\r');
    }
    (usize::from(total), special)
  }

  let (blocks, tail) = bytes.as_chunks::<64>();
  let mut prefix = blocks.len() * 64;
  let mut extra = 0;
  for (i, block) in blocks.iter().enumerate() {
    if !needs_escape_in_block(block) {
      continue;
    }
    prefix = prefix.min(i * 64);
    let (n, special) = count(block);
    extra += n;
    if special {
      extra += control_expansion(&bytes[i * 64..], direct);
    }
  }
  let (n, special) = count(tail);
  if special {
    extra += control_expansion(tail, direct);
  }
  (prefix, extra + n)
}

// A JSON escape ends in at most four hex digits. Only a following run of
// at least four more could create a new eight-digit match. Look past the
// block boundary, but charge the expansion only to this block.
#[cold]
fn control_expansion(bytes: &[u8], direct: &mut bool) -> usize {
  let mut extra = 0;
  for (i, &b) in bytes.iter().take(64).enumerate() {
    if b >= 32 || matches!(b, b'\t' | b'\n' | b'\r') {
      continue;
    }
    if bytes
      .get(i + 1..i + 5)
      .is_some_and(|next| next.iter().all(u8::is_ascii_hexdigit))
    {
      *direct = false;
    }
    // Backspace and form feed use two bytes, other controls use six.
    if !matches!(b, 8 | 12) {
      extra += 4;
    }
  }
  extra
}

// Keep the escape loop out of the per-fragment visitor so the raw path stays small.
#[inline(never)]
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
      && !needs_escape_in_block(block)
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
    self.0.visit_json(|part| match part {
      Fragment::Raw(s) => on_chunk(s),
      Fragment::String(s) => quoted_json(s, on_chunk),
    });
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
