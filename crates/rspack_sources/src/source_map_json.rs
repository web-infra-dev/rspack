use std::io::{self, Write};

use bytes_str::BytesStr;

use crate::{Result, SourceMap, source_map::is_all_none};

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

pub(crate) enum JsonPart<'a> {
  Raw(&'a str),
  String(&'a str),
  SourcesContent(&'a [Option<BytesStr>]),
}

pub(crate) fn visit_map_json_parts<'a>(
  map: &'a SourceMap,
  version: &'a str,
  ignore_list: Option<&'a str>,
  emit: &mut dyn FnMut(JsonPart<'a>) -> Result<()>,
) -> Result<()> {
  use JsonPart::{Raw, SourcesContent, String};

  fn string_array<'a>(
    items: &'a [BytesStr],
    emit: &mut dyn FnMut(JsonPart<'a>) -> Result<()>,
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

pub(crate) fn quoted_json<'a>(value: &'a str, on_chunk: &mut dyn FnMut(&'a str)) {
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
