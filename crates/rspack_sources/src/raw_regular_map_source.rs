use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
  sync::{Arc, OnceLock},
};

use bytes_str::BytesStr;

use crate::{
  MapOptions, Result, Source, SourceMap, SourceValue,
  helpers::{Chunks, RawRopeChunks, StreamChunks},
  source::is_all_none,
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
pub struct RawRegularMapSource(Arc<MapData>);

impl RawRegularMapSource {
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

pub(crate) struct CountingWriter<W> {
  pub(crate) inner: W,
  pub(crate) written: usize,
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

pub(crate) enum Part<'a> {
  Raw(&'a str),
  String(&'a str),
  SourcesContent(&'a [Option<BytesStr>]),
}

impl MapData {
  fn to_json(&self) -> String {
    // Reuse the capacity estimate and concrete Vec writer so emission needs
    // only one SIMD serialization pass. Retain the length, never the JSON.
    let json = self.map.to_json();
    let _ = self.size.set(json.len());
    json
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
}

pub(crate) fn visit_map_json_parts<'a>(
  map: &'a SourceMap,
  version: &'a str,
  ignore_list: Option<&'a str>,
  emit: &mut dyn FnMut(Part<'a>) -> Result<()>,
) -> Result<()> {
  use Part::{Raw, SourcesContent, String};

  fn string_array<'a>(
    items: &'a [BytesStr],
    emit: &mut dyn FnMut(Part<'a>) -> Result<()>,
  ) -> Result<()> {
    for (index, item) in items.iter().enumerate() {
      if index != 0 {
        emit(Raw(","))?;
      }
      emit(String(item))?;
    }
    Ok(())
  }

  emit(Raw("{\"version\":"))?;
  emit(Raw(version))?;
  if let Some(file) = map.file.as_deref() {
    emit(Raw(",\"file\":"))?;
    emit(String(file))?;
  }
  emit(Raw(",\"sources\":["))?;
  string_array(map.sources(), emit)?;
  emit(Raw("]"))?;
  if !is_all_none(&map.sources_content) {
    emit(Raw(",\"sourcesContent\":"))?;
    emit(SourcesContent(map.sources_content()))?;
  }
  emit(Raw(",\"names\":["))?;
  string_array(map.names(), emit)?;
  emit(Raw("],\"mappings\":"))?;
  emit(String(&map.mappings))?;
  for (key, value) in [
    (",\"sourceRoot\":", map.source_root.as_deref()),
    (",\"debugId\":", map.debug_id.as_deref()),
  ] {
    if let Some(value) = value {
      emit(Raw(key))?;
      emit(String(value))?;
    }
  }
  if let Some(ignore_list) = ignore_list {
    emit(Raw(",\"ignoreList\":"))?;
    emit(Raw(ignore_list))?;
  }
  emit(Raw("}"))
}

pub(crate) fn sources_content_rope<'a>(
  content: &'a [Option<BytesStr>],
  on_chunk: &mut dyn FnMut(&'a str),
) {
  on_chunk("[");
  for (index, source) in content.iter().enumerate() {
    if index != 0 {
      on_chunk(",");
    }
    if let Some(source) = source {
      quoted_json(source, on_chunk);
    } else {
      on_chunk("null");
    }
  }
  on_chunk("]");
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

impl Source for RawRegularMapSource {
  fn mapped(&self) -> bool {
    false
  }

  fn source(&self) -> SourceValue<'_> {
    SourceValue::String(Cow::Owned(self.0.to_json()))
  }

  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    visit_map_json_parts(
      &self.0.map,
      &self.0.version,
      self.0.ignore_list.as_deref(),
      &mut |part| {
        match part {
          Part::Raw(s) => on_chunk(s),
          Part::String(value) => quoted_json(value, on_chunk),
          Part::SourcesContent(content) => sources_content_rope(content, on_chunk),
        }
        Ok(())
      },
    )
    .expect("visiting map JSON parts cannot fail");
  }

  fn buffer(&self) -> Cow<'_, [u8]> {
    Cow::Owned(self.0.to_json().into_bytes())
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

impl PartialEq for RawRegularMapSource {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
  }
}
impl Eq for RawRegularMapSource {}

impl Hash for RawRegularMapSource {
  fn hash<H: Hasher>(&self, state: &mut H) {
    "RawRegularMapSource".hash(state);
    self.0.hash(state);
  }
}

impl std::fmt::Debug for RawRegularMapSource {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RawRegularMapSource")
      .field("size", &self.size())
      .field("sources", &self.original_map().sources().len())
      .finish()
  }
}

impl StreamChunks for RawRegularMapSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    Box::new(RawRopeChunks(self))
  }
}
