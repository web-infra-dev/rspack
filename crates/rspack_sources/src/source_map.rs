use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
};

use bytes::Bytes;
use bytes_str::BytesStr;
use serde::{Serialize, Serializer};
use simd_json::{BorrowedValue, ErrorType, prelude::*};
use triomphe::ThinArc;

use crate::{Result, encoder::FullMappingsEncoder, helpers::decode_mappings};

pub(crate) fn is_all_none(val: &Option<ThinArc<(), Option<BytesStr>>>) -> bool {
  val
    .as_ref()
    .is_none_or(|items| items.slice.iter().all(Option::is_none))
}

pub(crate) fn shared_slice<T>(items: impl ExactSizeIterator<Item = T>) -> Option<ThinArc<(), T>> {
  // Empty field arrays need neither an allocation nor a shared reference count.
  (items.len() != 0).then(|| ThinArc::from_header_and_iter((), items))
}

fn shrink_string(text: &mut BytesStr) {
  // Unlike BytesStr::into_vec(), this conversion can reuse uniquely owned Bytes.
  let bytes: Vec<u8> = std::mem::take(text).into_bytes().into();
  let bytes = Bytes::from(bytes.into_boxed_slice());
  // SAFETY: Converting and shrinking the buffer preserves the valid UTF-8 bytes
  // from the original BytesStr.
  *text = unsafe { BytesStr::from_utf8_unchecked(bytes) };
}

fn shrink_shared_slice<T>(
  items: &mut Option<ThinArc<(), T>>,
  mut shrink: impl FnMut(&mut T),
  copy: impl FnMut(&T) -> T,
) {
  let Some(items) = items else { return };
  let unique = items.with_arc_mut(|arc| {
    let Some(items) = triomphe::Arc::get_mut(arc) else {
      return false;
    };
    for item in items.slice_mut() {
      shrink(item);
    }
    true
  });
  if !unique {
    // The old array retains these handles, so they cannot be uniquely owned.
    // Copy the visible text directly without cloning and dropping each handle.
    *items = ThinArc::from_header_and_iter((), items.slice.iter().map(copy));
  }
}

fn serialize_shared_slice<T: Serialize, S: Serializer>(
  value: &Option<ThinArc<(), T>>,
  serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
  value
    .as_ref()
    .map_or(&[][..], |items| &items.slice)
    .serialize(serializer)
}

fn serialize_ignore_list<S: Serializer>(
  value: &Option<ThinArc<(), u32>>,
  serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
  value.as_ref().map(|list| &list.slice).serialize(serializer)
}

/// A source map owning shared UTF-8 text independently of its generating Source.
/// Cloning shares immutable text and field arrays; setters replace individual fields.
#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct SourceMap {
  pub(crate) version: u8,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) file: Option<BytesStr>,
  #[serde(serialize_with = "serialize_shared_slice")]
  pub(crate) sources: Option<ThinArc<(), BytesStr>>,
  #[serde(
    rename = "sourcesContent",
    skip_serializing_if = "is_all_none",
    serialize_with = "serialize_shared_slice"
  )]
  pub(crate) sources_content: Option<ThinArc<(), Option<BytesStr>>>,
  #[serde(serialize_with = "serialize_shared_slice")]
  pub(crate) names: Option<ThinArc<(), BytesStr>>,
  pub(crate) mappings: BytesStr,
  #[serde(rename = "sourceRoot", skip_serializing_if = "Option::is_none")]
  pub(crate) source_root: Option<BytesStr>,
  #[serde(rename = "debugId", skip_serializing_if = "Option::is_none")]
  pub(crate) debug_id: Option<BytesStr>,
  #[serde(
    rename = "ignoreList",
    skip_serializing_if = "Option::is_none",
    serialize_with = "serialize_ignore_list"
  )]
  pub(crate) ignore_list: Option<ThinArc<(), u32>>,
}

impl SourceMap {
  /// Share this source map's immutable text and field arrays.
  pub fn as_borrowed(&self) -> Self {
    self.clone()
  }

  /// Create a source map from shared UTF-8 text.
  pub fn new(
    mappings: BytesStr,
    sources: Vec<BytesStr>,
    sources_content: Vec<Option<BytesStr>>,
    names: Vec<BytesStr>,
  ) -> Self {
    Self {
      version: 3,
      file: None,
      mappings,
      sources: shared_slice(sources.into_iter()),
      sources_content: shared_slice(sources_content.into_iter()),
      names: shared_slice(names.into_iter()),
      source_root: None,
      debug_id: None,
      ignore_list: None,
    }
  }

  /// Create a source map, sharing decoded strings in the input allocation.
  pub fn from_bytes(mut bytes: Vec<u8>) -> Result<Self> {
    #[allow(unsafe_code)]
    // SAFETY: The slice exclusively borrows this Vec's allocation during parsing.
    // Its lifetime is deliberately independent of the Vec header, so the Vec can
    // subsequently move into Bytes::from_owner without moving its allocation.
    // After parsing, only immutable string views remain. The buffer is never
    // mutated again, and `parsed` drops the tape before its owner on both return
    // and unwind. Only independently owning BytesStr slices leave this function.
    let input = unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr(), bytes.len()) };
    let tape = simd_json::to_tape(input)?;
    // Keep from_owner: Bytes::from(Vec) may convert to Box<[u8]>, invalidating the
    // tape's references even if the allocation's address does not change.
    let parsed = (tape, Bytes::from_owner(bytes));
    let value = parsed.0.as_value();
    let object = value
      .as_object()
      .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedMap))?;
    let mut raw_fields = [None; 8];
    let mut duplicate = false;
    for (key, value) in object.iter() {
      let index = match key {
        "mappings" => 0,
        "file" => 1,
        "sources" => 2,
        "sourcesContent" => 3,
        "names" => 4,
        "sourceRoot" => 5,
        "debugId" => 6,
        "ignoreList" => 7,
        _ => continue,
      };
      duplicate |= raw_fields[index].replace(value).is_some();
    }
    if duplicate {
      // Preserve the DOM parser's feature-dependent duplicate-key behavior.
      let value = simd_json::value::lazy::Value::from_tape(value).into_value();
      deserialize_source_map(&value, &parsed.1)
    } else {
      deserialize_source_map_tape(raw_fields, &parsed.1)
    }
  }

  /// Create a source map from a JSON string, reusing its allocation.
  pub fn from_json(json: String) -> Result<Self> {
    Self::from_bytes(json.into_bytes())
  }

  /// Get the file field.
  pub fn file(&self) -> Option<&str> {
    self.file.as_deref()
  }
  /// Set the file field.
  pub fn set_file(&mut self, file: Option<BytesStr>) {
    self.file = file;
  }
  /// Get the ignoreList field.
  pub fn ignore_list(&self) -> Option<&[u32]> {
    self.ignore_list.as_ref().map(|list| &list.slice)
  }
  /// Set the ignoreList field.
  pub fn set_ignore_list(&mut self, ignore_list: Option<Cow<'_, [u32]>>) {
    self.ignore_list =
      ignore_list.map(|list| ThinArc::from_header_and_iter((), list.iter().copied()));
  }
  /// Get the decoded mappings.
  pub fn decoded_mappings(&self) -> impl Iterator<Item = Mapping> + '_ {
    decode_mappings(self)
  }
  /// Get the encoded mappings.
  pub fn mappings(&self) -> &str {
    &self.mappings
  }
  /// Get the shared source names.
  pub fn sources(&self) -> &[BytesStr] {
    self.sources.as_ref().map_or(&[], |items| &items.slice)
  }
  /// Set the shared source names.
  pub fn set_sources<T: Into<BytesStr>>(&mut self, sources: impl IntoIterator<Item = T>) {
    self.sources = shared_slice(
      sources
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>()
        .into_iter(),
    );
  }
  /// Get a source name by index.
  pub fn get_source(&self, index: usize) -> Option<&str> {
    self.sources().get(index).map(BytesStr::as_str)
  }
  /// Get the shared source contents. Missing content is None; empty text is Some("").
  pub fn sources_content(&self) -> &[Option<BytesStr>] {
    self
      .sources_content
      .as_ref()
      .map_or(&[], |items| &items.slice)
  }
  /// Set the shared source contents.
  pub fn set_sources_content(&mut self, sources_content: Vec<Option<BytesStr>>) {
    self.sources_content = shared_slice(sources_content.into_iter());
  }

  /// Compact text storage to the visible contents without changing map data.
  ///
  /// This releases this map's references to larger input allocations. Ordinary
  /// uniquely owned buffers and field arrays can be reused; shared, static, and
  /// `Bytes::from_owner` text may be copied even if it is already compact.
  /// Other maps that share the old storage remain unchanged and may retain it.
  /// Prefer this for long-lived maps after removing or replacing fields; maps
  /// that are immediately serialized and dropped do not need compaction.
  pub fn shrink_to_fit(&mut self) {
    for text in self
      .file
      .iter_mut()
      .chain(self.source_root.iter_mut())
      .chain(self.debug_id.iter_mut())
    {
      shrink_string(text);
    }
    shrink_string(&mut self.mappings);
    let copy = |text: &BytesStr| BytesStr::from_str_slice(text);
    shrink_shared_slice(&mut self.sources, shrink_string, copy);
    shrink_shared_slice(&mut self.names, shrink_string, copy);
    if !is_all_none(&self.sources_content) {
      shrink_shared_slice(
        &mut self.sources_content,
        |content| {
          if let Some(text) = content {
            shrink_string(text);
          }
        },
        |content| content.as_deref().map(BytesStr::from_str_slice),
      );
    }
  }
  /// Get shared source content by index.
  pub fn get_source_content(&self, index: usize) -> Option<&BytesStr> {
    self.sources_content().get(index).and_then(Option::as_ref)
  }
  /// Get the shared names.
  pub fn names(&self) -> &[BytesStr] {
    self.names.as_ref().map_or(&[], |items| &items.slice)
  }
  /// Get a name by index.
  pub fn get_name(&self, index: usize) -> Option<&str> {
    self.names().get(index).map(BytesStr::as_str)
  }
  /// Set the shared names.
  pub fn set_names<T: Into<BytesStr>>(&mut self, names: impl IntoIterator<Item = T>) {
    self.names = shared_slice(
      names
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>()
        .into_iter(),
    );
  }
  /// Get the source root.
  pub fn source_root(&self) -> Option<&str> {
    self.source_root.as_deref()
  }
  /// Set the source root.
  pub fn set_source_root(&mut self, source_root: Option<BytesStr>) {
    self.source_root = source_root;
  }
  /// Set the debug identifier.
  pub fn set_debug_id(&mut self, debug_id: Option<BytesStr>) {
    self.debug_id = debug_id;
  }
  /// Get the debug identifier.
  pub fn get_debug_id(&self) -> Option<&str> {
    self.debug_id.as_deref()
  }

  /// Estimate the JSON string size for pre-allocation.
  ///
  /// This estimation aims to be accurate in ~90% of cases to avoid reallocation.
  /// The formula accounts for:
  /// - Fixed overhead: `{"version":3,"sources":[],"names":[],"mappings":""}`
  /// - Per-field and per-element lengths, including commas and quotes
  /// - Extra escaping overhead for `sourcesContent` and a ~10% overall safety margin
  #[inline]
  pub fn json_size_hint(&self) -> usize {
    // Base structure overhead:
    // {"version":3,"sources":[],"sourcesContent":[],"names":[],"mappings":""}
    // ≈ 70 bytes base + optional fields
    let mut size: usize = 70;

    // file field: "file":"...",
    if let Some(file) = &self.file {
      size += 9 + file.len(); // "file":"", + content
    }

    // sources array: each element needs quotes + comma + potential escaping
    // ["src/a.js","src/b.js"] = 2 + (len + 3) * count - 1
    let sources_len: usize = self.sources().iter().map(|s| s.len()).sum();
    size += 2 + sources_len + self.sources().len() * 3;

    // sourcesContent array
    if !self.sources_content().is_empty() {
      let content_len: usize = self
        .sources_content()
        .iter()
        .flatten()
        .map(|c| c.len())
        .sum();
      // Source content often contains special characters that need escaping
      // Estimate 10% escaping overhead for source content
      size += 19 + content_len + (content_len / 10) + self.sources_content().len() * 5;
    }

    // names array
    let names_len: usize = self.names().iter().map(|n| n.len()).sum();
    size += 2 + names_len + self.names().len() * 3;

    // mappings string (usually the largest part)
    // VLQ mappings rarely need escaping, add small overhead
    size += self.mappings.len() + 14; // "mappings":"...",

    // sourceRoot field
    if let Some(source_root) = &self.source_root {
      size += 15 + source_root.len(); // "sourceRoot":"...",
    }

    // debugId field
    if let Some(debug_id) = &self.debug_id {
      size += 12 + debug_id.len(); // "debugId":"...",
    }

    // ignoreList field: [0,1,2] - numbers as strings
    if let Some(ignore_list) = self.ignore_list() {
      // "ignoreList":[]
      size += 14;
      // Each number: up to 10 digits + comma
      size += ignore_list.len() * 6;
    }

    // Add 10% safety margin to handle edge cases (escaping, larger numbers, etc.)
    size + size / 10
  }

  /// Serialize the source map as JSON into a writer.
  pub fn write_json(&self, writer: impl Write) -> io::Result<()> {
    let mut buffered = StackBufWriter::new(writer);
    self.write_json_to_sink(&mut buffered)?;
    buffered.flush()
  }

  /// Generate source map to a json string.
  pub fn to_json(&self) -> String {
    let mut buffer = Vec::with_capacity(self.json_size_hint());
    // Writing into a `Vec<u8>` is infallible.
    let _ = self.write_json_to_sink(&mut buffer);

    // SAFETY: `write_json_to_sink` only emits ASCII JSON syntax and verbatim
    // slices of valid UTF-8 `&str` inputs, so `buffer` is always valid UTF-8.
    #[allow(unsafe_code)]
    unsafe {
      String::from_utf8_unchecked(buffer)
    }
  }

  fn write_json_to_sink<S: JsonSink>(&self, sink: &mut S) -> io::Result<()> {
    if self.version == 3 {
      sink.push_bytes(b"{\"version\":3")?;
    } else {
      sink.push_bytes(b"{\"version\":")?;
      write_u32(sink, u32::from(self.version))?;
    }

    if let Some(file) = &self.file {
      sink.push_bytes(b",\"file\":")?;
      write_json_str(sink, file)?;
    }

    sink.push_bytes(b",\"sources\":[")?;
    for (idx, source) in self.sources().iter().enumerate() {
      if idx != 0 {
        sink.push_byte(b',')?;
      }
      write_json_str(sink, source)?;
    }
    sink.push_byte(b']')?;

    if !is_all_none(&self.sources_content) {
      sink.push_bytes(b",\"sourcesContent\":[")?;
      for (idx, content) in self.sources_content().iter().enumerate() {
        if idx != 0 {
          sink.push_byte(b',')?;
        }
        match content {
          Some(text) => write_json_str(sink, text)?,
          None => sink.push_bytes(b"null")?,
        }
      }
      sink.push_byte(b']')?;
    }

    sink.push_bytes(b",\"names\":[")?;
    for (idx, name) in self.names().iter().enumerate() {
      if idx != 0 {
        sink.push_byte(b',')?;
      }
      write_json_str(sink, name)?;
    }
    sink.push_byte(b']')?;

    sink.push_bytes(b",\"mappings\":")?;
    write_json_str(sink, &self.mappings)?;

    if let Some(source_root) = &self.source_root {
      sink.push_bytes(b",\"sourceRoot\":")?;
      write_json_str(sink, source_root)?;
    }

    if let Some(debug_id) = &self.debug_id {
      sink.push_bytes(b",\"debugId\":")?;
      write_json_str(sink, debug_id)?;
    }

    if let Some(ignore_list) = self.ignore_list() {
      sink.push_bytes(b",\"ignoreList\":[")?;
      for (idx, &index) in ignore_list.iter().enumerate() {
        if idx != 0 {
          sink.push_byte(b',')?;
        }
        write_u32(sink, index)?;
      }
      sink.push_byte(b']')?;
    }

    sink.push_byte(b'}')
  }

  /// Compose `outer` (generated → intermediate) with `self` (intermediate →
  /// original), yielding a map from generated to original positions.
  /// Outer mappings must be in generated order and refer to the intermediate
  /// source described by `self`. Their name IDs index `outer_names`.
  pub fn compose(
    &self,
    outer: impl Iterator<Item = Mapping>,
    outer_names: impl ExactSizeIterator<Item = BytesStr>,
  ) -> Self {
    let mut inner = Vec::with_capacity(self.mappings().len() / 5);
    inner.extend(self.decoded_mappings());
    let mut encoder = FullMappingsEncoder::new();
    remap_tokens(&mut inner, outer, self.names().len() as u32, |token| {
      encoder.encode_segment(&token);
    });

    let names = if outer_names.len() == 0 {
      self.names.clone()
    } else {
      let mut names = Vec::with_capacity(self.names().len() + outer_names.len());
      names.extend_from_slice(self.names());
      names.extend(outer_names);
      shared_slice(names.into_iter())
    };
    Self {
      version: 3,
      sources: self.sources.clone(),
      sources_content: self.sources_content.clone(),
      names,
      mappings: encoder.drain().into(),
      file: None,
      source_root: None,
      ignore_list: None,
      debug_id: None,
    }
  }
}

/// Lookup table for JSON string escaping (RFC 8259):
/// - `0`: no escaping needed
/// - `1`: control byte requiring `\u00xx`
/// - other (`b'b'`, `b't'`, `b'n'`, `b'f'`, `b'r'`, `b'"'`, `b'\\'`): 2-byte `\X` escape
const JSON_ESCAPE_LUT: [u8; 256] = {
  let mut lut = [0u8; 256];
  let mut i = 0;
  while i < 0x20 {
    lut[i] = 1;
    i += 1;
  }
  lut[0x08] = b'b';
  lut[0x09] = b't';
  lut[0x0A] = b'n';
  lut[0x0C] = b'f';
  lut[0x0D] = b'r';
  lut[b'"' as usize] = b'"';
  lut[b'\\' as usize] = b'\\';
  lut
};

trait JsonSink {
  fn push_bytes(&mut self, bytes: &[u8]) -> io::Result<()>;
  fn push_byte(&mut self, byte: u8) -> io::Result<()>;

  #[inline]
  fn push_json_str(&mut self, s: &str) -> io::Result<()>
  where
    Self: Sized,
  {
    self.push_byte(b'"')?;
    write_json_str_body(self, s.as_bytes())?;
    self.push_byte(b'"')
  }
}

impl JsonSink for Vec<u8> {
  #[inline]
  fn push_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
    self.extend_from_slice(bytes);
    Ok(())
  }

  #[inline]
  fn push_byte(&mut self, byte: u8) -> io::Result<()> {
    self.push(byte);
    Ok(())
  }

  #[inline]
  fn push_json_str(&mut self, s: &str) -> io::Result<()> {
    write_json_str_vec(self, s.as_bytes());
    Ok(())
  }
}

/// Small stack-allocated buffer that coalesces tiny JSON writes (quotes, commas,
/// escapes, short identifiers) before flushing to an arbitrary `io::Write` (often
/// `&mut dyn Write`), while passing multi-kilobyte clean slices (such as `mappings`)
/// straight through without an extra copy.
struct StackBufWriter<W: Write> {
  writer: W,
  buf: [u8; 4096],
  len: usize,
}

impl<W: Write> StackBufWriter<W> {
  #[inline]
  fn new(writer: W) -> Self {
    Self {
      writer,
      buf: [0u8; 4096],
      len: 0,
    }
  }

  #[inline]
  fn flush(&mut self) -> io::Result<()> {
    if self.len != 0 {
      self.writer.write_all(&self.buf[..self.len])?;
      self.len = 0;
    }
    Ok(())
  }
}

impl<W: Write> JsonSink for StackBufWriter<W> {
  #[inline]
  fn push_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() <= self.buf.len() - self.len {
      self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
      self.len += bytes.len();
      return Ok(());
    }
    self.flush()?;
    if bytes.len() >= self.buf.len() {
      self.writer.write_all(bytes)
    } else {
      self.buf[..bytes.len()].copy_from_slice(bytes);
      self.len = bytes.len();
      Ok(())
    }
  }

  #[inline]
  fn push_byte(&mut self, byte: u8) -> io::Result<()> {
    if self.len == self.buf.len() {
      self.flush()?;
    }
    self.buf[self.len] = byte;
    self.len += 1;
    Ok(())
  }
}

#[inline]
fn write_u32<S: JsonSink>(sink: &mut S, mut value: u32) -> io::Result<()> {
  if value < 10 {
    return sink.push_byte(b'0' + value as u8);
  }
  let mut buf = [0u8; 10];
  let mut i = buf.len();
  while value > 0 {
    i -= 1;
    buf[i] = b'0' + (value % 10) as u8;
    value /= 10;
  }
  sink.push_bytes(&buf[i..])
}

#[inline]
fn write_escaped_byte<S: JsonSink>(sink: &mut S, b: u8) -> io::Result<()> {
  const HEX: &[u8; 16] = b"0123456789abcdef";
  let esc = JSON_ESCAPE_LUT[b as usize];
  if esc > 1 {
    sink.push_bytes(&[b'\\', esc])
  } else {
    sink.push_bytes(&[
      b'\\',
      b'u',
      b'0',
      b'0',
      HEX[(b >> 4) as usize],
      HEX[(b & 0x0F) as usize],
    ])
  }
}

#[inline]
fn write_json_str<S: JsonSink>(sink: &mut S, s: &str) -> io::Result<()> {
  sink.push_json_str(s)
}

#[cfg(any(
  all(target_arch = "aarch64", target_endian = "little"),
  target_arch = "x86_64",
  target_arch = "x86"
))]
#[cold]
#[inline(never)]
#[allow(unsafe_code)]
fn reserve_json_buf(buf: &mut Vec<u8>, dst: *mut u8, needed: usize) -> (*mut u8, *mut u8) {
  // SAFETY: `dst` always points within `buf.as_ptr()..=buf.as_ptr().add(buf.capacity())`,
  // and every byte up to `dst` has already been initialized.
  unsafe {
    let written = dst.offset_from(buf.as_ptr()) as usize;
    buf.set_len(written);
    buf.reserve(needed);
    let base = buf.as_mut_ptr();
    (base.add(written), base.add(buf.capacity()))
  }
}

/// Write a single JSON-escaped byte to `dst`, returning the updated write pointer.
///
/// # Safety
/// Caller must ensure `dst` has at least 6 bytes of writable spare capacity.
#[cfg(any(
  all(target_arch = "aarch64", target_endian = "little"),
  target_arch = "x86_64",
  target_arch = "x86"
))]
#[inline]
#[allow(unsafe_code)]
unsafe fn write_escaped_byte_ptr(dst: *mut u8, b: u8) -> *mut u8 {
  const HEX: &[u8; 16] = b"0123456789abcdef";
  let esc = JSON_ESCAPE_LUT[b as usize];
  // SAFETY: Caller guarantees at least 6 bytes of writable capacity at `dst`.
  unsafe {
    if esc > 1 {
      *dst = b'\\';
      *dst.add(1) = esc;
      dst.add(2)
    } else {
      *dst = b'\\';
      *dst.add(1) = b'u';
      *dst.add(2) = b'0';
      *dst.add(3) = b'0';
      *dst.add(4) = HEX[(b >> 4) as usize];
      *dst.add(5) = HEX[(b & 0x0F) as usize];
      dst.add(6)
    }
  }
}

/// Fused single-pass SIMD JSON string writer directly into `Vec<u8>`.
/// Writes opening/closing quotes, copies clean SIMD blocks straight from vector
/// registers without a second memory pass or `memcpy`, and updates `Vec::len` once.
#[inline]
fn write_json_str_vec(buf: &mut Vec<u8>, bytes: &[u8]) {
  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  {
    write_json_str_vec_neon(buf, bytes);
  }
  #[cfg(target_arch = "x86_64")]
  {
    if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
      // SAFETY: Checked `avx2` support via `is_x86_feature_detected!`.
      #[allow(unsafe_code)]
      unsafe {
        write_json_str_vec_avx2(buf, bytes);
      }
      return;
    }
    // SAFETY: SSE2 is guaranteed on all x86_64 targets.
    #[allow(unsafe_code)]
    unsafe {
      write_json_str_vec_sse2(buf, bytes);
    }
  }
  #[cfg(target_arch = "x86")]
  {
    if bytes.len() >= 16 && std::arch::is_x86_feature_detected!("sse2") {
      // SAFETY: Checked `sse2` support via `is_x86_feature_detected!`.
      #[allow(unsafe_code)]
      unsafe {
        write_json_str_vec_sse2(buf, bytes);
      }
      return;
    }
    buf.push(b'"');
    let _ = write_json_str_body_swar(buf, bytes);
    buf.push(b'"');
  }
  #[cfg(not(any(
    all(target_arch = "aarch64", target_endian = "little"),
    target_arch = "x86_64",
    target_arch = "x86"
  )))]
  {
    buf.push(b'"');
    let _ = write_json_str_body_swar(buf, bytes);
    buf.push(b'"');
  }
}

/// Write trailing scalar bytes `bytes[i..]` and closing `"` to `dst`, then commit `buf.len()`.
///
/// # Safety
/// Caller must guarantee `dst` belongs to `buf`, all bytes in `buf.as_ptr()..dst` are
/// initialized, and `(dst_end - dst) >= (bytes.len() - i) * 6 + 1`.
#[cfg(any(
  all(target_arch = "aarch64", target_endian = "little"),
  target_arch = "x86_64",
  target_arch = "x86"
))]
#[inline]
#[allow(unsafe_code)]
unsafe fn finish_json_str_vec_tail(
  buf: &mut Vec<u8>,
  bytes: &[u8],
  mut i: usize,
  mut dst: *mut u8,
) {
  let len = bytes.len();
  let ptr = bytes.as_ptr();
  // SAFETY: Caller guarantees sufficient spare capacity for worst-case escaping + closing `"`.
  unsafe {
    while i < len {
      let b = *ptr.add(i);
      if JSON_ESCAPE_LUT[b as usize] != 0 {
        dst = write_escaped_byte_ptr(dst, b);
      } else {
        *dst = b;
        dst = dst.add(1);
      }
      i += 1;
    }
    *dst = b'"';
    dst = dst.add(1);
    let written = dst.offset_from(buf.as_ptr()) as usize;
    buf.set_len(written);
  }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
fn write_json_str_vec_neon(buf: &mut Vec<u8>, bytes: &[u8]) {
  use std::arch::aarch64::{
    vceqq_u8, vcltq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vmaxvq_u8, vorrq_u8,
    vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vst1q_u8,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;

  // SAFETY: NEON is always available on aarch64. Every load stays within `bytes[..len]`,
  // and `dst_end - dst` is checked before each block so every store stays within `buf`'s
  // allocated capacity. `reserve_json_buf` commits `buf.len()` before any reallocation.
  #[allow(unsafe_code)]
  unsafe {
    let mut dst = buf.as_mut_ptr().add(buf.len());
    let mut dst_end = buf.as_mut_ptr().add(buf.capacity());

    let initial_need = if len < 64 { len * 6 + 2 } else { 385 };
    if (dst_end as usize) - (dst as usize) < initial_need {
      (dst, dst_end) = reserve_json_buf(buf, dst, (len + len / 8 + 2).max(initial_need));
    }

    *dst = b'"';
    dst = dst.add(1);

    if len >= 16 {
      let v_ctrl = vdupq_n_u8(0x20);
      let v_quote = vdupq_n_u8(b'"');
      let v_bs = vdupq_n_u8(b'\\');

      while i + 64 <= len {
        // 64 input bytes expand to at most 64 * 6 = 384 bytes.
        if (dst_end as usize) - (dst as usize) < 384 {
          let rem = len - i;
          (dst, dst_end) = reserve_json_buf(buf, dst, (rem + rem / 4 + 2).max(384));
        }

        let v0 = vld1q_u8(ptr.add(i));
        let v1 = vld1q_u8(ptr.add(i + 16));
        let v2 = vld1q_u8(ptr.add(i + 32));
        let v3 = vld1q_u8(ptr.add(i + 48));

        let m0 = vorrq_u8(
          vorrq_u8(vcltq_u8(v0, v_ctrl), vceqq_u8(v0, v_quote)),
          vceqq_u8(v0, v_bs),
        );
        let m1 = vorrq_u8(
          vorrq_u8(vcltq_u8(v1, v_ctrl), vceqq_u8(v1, v_quote)),
          vceqq_u8(v1, v_bs),
        );
        let m2 = vorrq_u8(
          vorrq_u8(vcltq_u8(v2, v_ctrl), vceqq_u8(v2, v_quote)),
          vceqq_u8(v2, v_bs),
        );
        let m3 = vorrq_u8(
          vorrq_u8(vcltq_u8(v3, v_ctrl), vceqq_u8(v3, v_quote)),
          vceqq_u8(v3, v_bs),
        );

        let any = vorrq_u8(vorrq_u8(m0, m1), vorrq_u8(m2, m3));
        if vmaxvq_u8(any) == 0 {
          vst1q_u8(dst, v0);
          vst1q_u8(dst.add(16), v1);
          vst1q_u8(dst.add(32), v2);
          vst1q_u8(dst.add(48), v3);
          dst = dst.add(64);
          i += 64;
          continue;
        }

        for (chunk_idx, (v, m)) in [(v0, m0), (v1, m1), (v2, m2), (v3, m3)]
          .into_iter()
          .enumerate()
        {
          let mut mask = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(
            vreinterpretq_u16_u8(m),
          )));
          if mask == 0 {
            vst1q_u8(dst, v);
            dst = dst.add(16);
          } else {
            let base = i + chunk_idx * 16;
            let mut cur = base;
            while mask != 0 {
              let off = (mask.trailing_zeros() >> 2) as usize;
              let pos = base + off;
              let run = pos - cur;
              if run != 0 {
                std::ptr::copy_nonoverlapping(ptr.add(cur), dst, run);
                dst = dst.add(run);
              }
              dst = write_escaped_byte_ptr(dst, *ptr.add(pos));
              cur = pos + 1;
              mask &= !(0xFu64 << (off * 4));
            }
            let rem = (base + 16) - cur;
            if rem != 0 {
              std::ptr::copy_nonoverlapping(ptr.add(cur), dst, rem);
              dst = dst.add(rem);
            }
          }
        }
        i += 64;
      }

      let tail_need = (len - i) * 6 + 1;
      if (dst_end as usize) - (dst as usize) < tail_need {
        (dst, _) = reserve_json_buf(buf, dst, tail_need);
      }

      while i + 16 <= len {
        let v = vld1q_u8(ptr.add(i));
        let m = vorrq_u8(
          vorrq_u8(vcltq_u8(v, v_ctrl), vceqq_u8(v, v_quote)),
          vceqq_u8(v, v_bs),
        );
        let mut mask = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(
          vreinterpretq_u16_u8(m),
        )));
        if mask == 0 {
          vst1q_u8(dst, v);
          dst = dst.add(16);
        } else {
          let mut cur = i;
          while mask != 0 {
            let off = (mask.trailing_zeros() >> 2) as usize;
            let pos = i + off;
            let run = pos - cur;
            if run != 0 {
              std::ptr::copy_nonoverlapping(ptr.add(cur), dst, run);
              dst = dst.add(run);
            }
            dst = write_escaped_byte_ptr(dst, *ptr.add(pos));
            cur = pos + 1;
            mask &= !(0xFu64 << (off * 4));
          }
          let rem = (i + 16) - cur;
          if rem != 0 {
            std::ptr::copy_nonoverlapping(ptr.add(cur), dst, rem);
            dst = dst.add(rem);
          }
        }
        i += 16;
      }
    }

    finish_json_str_vec_tail(buf, bytes, i, dst);
  }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code)]
unsafe fn write_json_str_vec_avx2(buf: &mut Vec<u8>, bytes: &[u8]) {
  use std::arch::x86_64::{
    __m128i, __m256i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8,
    _mm_or_si128, _mm_set1_epi8, _mm_storeu_si128, _mm256_cmpeq_epi8, _mm256_loadu_si256,
    _mm256_max_epu8, _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8, _mm256_storeu_si256,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;

  // SAFETY: Caller verified AVX2 support. Capacity is checked before each block so every
  // store stays within `buf`'s allocation, and all loads stay within `bytes[..len]`.
  unsafe {
    let mut dst = buf.as_mut_ptr().add(buf.len());
    let mut dst_end = buf.as_mut_ptr().add(buf.capacity());

    if (dst_end as usize) - (dst as usize) < 193 {
      (dst, dst_end) = reserve_json_buf(buf, dst, (len + len / 8 + 2).max(193));
    }

    *dst = b'"';
    dst = dst.add(1);

    let v_max_ctrl = _mm256_set1_epi8(0x1F_i8);
    let v_quote = _mm256_set1_epi8(b'"' as i8);
    let v_bs = _mm256_set1_epi8(b'\\' as i8);

    while i + 32 <= len {
      // 32 input bytes expand to at most 32 * 6 = 192 bytes.
      if (dst_end as usize) - (dst as usize) < 192 {
        let rem = len - i;
        (dst, dst_end) = reserve_json_buf(buf, dst, (rem + rem / 4 + 2).max(192));
      }

      let v = _mm256_loadu_si256(ptr.add(i).cast::<__m256i>());
      let is_ctrl = _mm256_cmpeq_epi8(_mm256_max_epu8(v, v_max_ctrl), v_max_ctrl);
      let is_special = _mm256_or_si256(_mm256_cmpeq_epi8(v, v_quote), _mm256_cmpeq_epi8(v, v_bs));
      let mut mask = _mm256_movemask_epi8(_mm256_or_si256(is_ctrl, is_special)) as u32;
      if mask == 0 {
        _mm256_storeu_si256(dst.cast::<__m256i>(), v);
        dst = dst.add(32);
      } else {
        let mut cur = i;
        while mask != 0 {
          let off = mask.trailing_zeros() as usize;
          let pos = i + off;
          let run = pos - cur;
          if run != 0 {
            std::ptr::copy_nonoverlapping(ptr.add(cur), dst, run);
            dst = dst.add(run);
          }
          dst = write_escaped_byte_ptr(dst, *ptr.add(pos));
          cur = pos + 1;
          mask &= mask - 1;
        }
        let rem = (i + 32) - cur;
        if rem != 0 {
          std::ptr::copy_nonoverlapping(ptr.add(cur), dst, rem);
          dst = dst.add(rem);
        }
      }
      i += 32;
    }

    let tail_need = (len - i) * 6 + 1;
    if (dst_end as usize) - (dst as usize) < tail_need {
      (dst, _) = reserve_json_buf(buf, dst, tail_need);
    }

    if i + 16 <= len {
      let v_max_ctrl = _mm_set1_epi8(0x1F_i8);
      let v_quote = _mm_set1_epi8(b'"' as i8);
      let v_bs = _mm_set1_epi8(b'\\' as i8);
      let v = _mm_loadu_si128(ptr.add(i).cast::<__m128i>());
      let is_ctrl = _mm_cmpeq_epi8(_mm_max_epu8(v, v_max_ctrl), v_max_ctrl);
      let is_special = _mm_or_si128(_mm_cmpeq_epi8(v, v_quote), _mm_cmpeq_epi8(v, v_bs));
      let mut mask = _mm_movemask_epi8(_mm_or_si128(is_ctrl, is_special)) as u32;
      if mask == 0 {
        _mm_storeu_si128(dst.cast::<__m128i>(), v);
        dst = dst.add(16);
      } else {
        let mut cur = i;
        while mask != 0 {
          let off = mask.trailing_zeros() as usize;
          let pos = i + off;
          let run = pos - cur;
          if run != 0 {
            std::ptr::copy_nonoverlapping(ptr.add(cur), dst, run);
            dst = dst.add(run);
          }
          dst = write_escaped_byte_ptr(dst, *ptr.add(pos));
          cur = pos + 1;
          mask &= mask - 1;
        }
        let rem = (i + 16) - cur;
        if rem != 0 {
          std::ptr::copy_nonoverlapping(ptr.add(cur), dst, rem);
          dst = dst.add(rem);
        }
      }
      i += 16;
    }

    finish_json_str_vec_tail(buf, bytes, i, dst);
  }
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "sse2")]
#[allow(unsafe_code)]
unsafe fn write_json_str_vec_sse2(buf: &mut Vec<u8>, bytes: &[u8]) {
  #[cfg(target_arch = "x86")]
  use std::arch::x86::{
    __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8, _mm_or_si128,
    _mm_set1_epi8, _mm_storeu_si128,
  };
  #[cfg(target_arch = "x86_64")]
  use std::arch::x86_64::{
    __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8, _mm_or_si128,
    _mm_set1_epi8, _mm_storeu_si128,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;

  // SAFETY: Caller verified SSE2 support. Capacity is checked before each block so every
  // store stays within `buf`'s allocation, and all loads stay within `bytes[..len]`.
  unsafe {
    let mut dst = buf.as_mut_ptr().add(buf.len());
    let mut dst_end = buf.as_mut_ptr().add(buf.capacity());

    let initial_need = if len < 16 { len * 6 + 2 } else { 97 };
    if (dst_end as usize) - (dst as usize) < initial_need {
      (dst, dst_end) = reserve_json_buf(buf, dst, (len + len / 8 + 2).max(initial_need));
    }

    *dst = b'"';
    dst = dst.add(1);

    if len >= 16 {
      let v_max_ctrl = _mm_set1_epi8(0x1F_i8);
      let v_quote = _mm_set1_epi8(b'"' as i8);
      let v_bs = _mm_set1_epi8(b'\\' as i8);

      while i + 16 <= len {
        // 16 input bytes expand to at most 16 * 6 = 96 bytes.
        if (dst_end as usize) - (dst as usize) < 96 {
          let rem = len - i;
          (dst, dst_end) = reserve_json_buf(buf, dst, (rem + rem / 4 + 2).max(96));
        }

        let v = _mm_loadu_si128(ptr.add(i).cast::<__m128i>());
        let is_ctrl = _mm_cmpeq_epi8(_mm_max_epu8(v, v_max_ctrl), v_max_ctrl);
        let is_special = _mm_or_si128(_mm_cmpeq_epi8(v, v_quote), _mm_cmpeq_epi8(v, v_bs));
        let mut mask = _mm_movemask_epi8(_mm_or_si128(is_ctrl, is_special)) as u32;
        if mask == 0 {
          _mm_storeu_si128(dst.cast::<__m128i>(), v);
          dst = dst.add(16);
        } else {
          let mut cur = i;
          while mask != 0 {
            let off = mask.trailing_zeros() as usize;
            let pos = i + off;
            let run = pos - cur;
            if run != 0 {
              std::ptr::copy_nonoverlapping(ptr.add(cur), dst, run);
              dst = dst.add(run);
            }
            dst = write_escaped_byte_ptr(dst, *ptr.add(pos));
            cur = pos + 1;
            mask &= mask - 1;
          }
          let rem = (i + 16) - cur;
          if rem != 0 {
            std::ptr::copy_nonoverlapping(ptr.add(cur), dst, rem);
            dst = dst.add(rem);
          }
        }
        i += 16;
      }

      let tail_need = (len - i) * 6 + 1;
      if (dst_end as usize) - (dst as usize) < tail_need {
        (dst, _) = reserve_json_buf(buf, dst, tail_need);
      }
    }

    finish_json_str_vec_tail(buf, bytes, i, dst);
  }
}

#[inline]
fn write_json_str_body<S: JsonSink>(sink: &mut S, bytes: &[u8]) -> io::Result<()> {
  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  {
    write_json_str_body_neon(sink, bytes)
  }
  #[cfg(target_arch = "x86_64")]
  {
    if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
      // SAFETY: Checked `avx2` support via `is_x86_feature_detected!`.
      #[allow(unsafe_code)]
      return unsafe { write_json_str_body_avx2(sink, bytes) };
    }
    // SAFETY: SSE2 is guaranteed on all x86_64 targets.
    #[allow(unsafe_code)]
    return unsafe { write_json_str_body_sse2(sink, bytes) };
  }
  #[cfg(target_arch = "x86")]
  {
    if bytes.len() >= 16 && std::arch::is_x86_feature_detected!("sse2") {
      // SAFETY: Checked `sse2` support via `is_x86_feature_detected!`.
      #[allow(unsafe_code)]
      return unsafe { write_json_str_body_sse2(sink, bytes) };
    }
    write_json_str_body_swar(sink, bytes)
  }
  #[cfg(not(any(
    all(target_arch = "aarch64", target_endian = "little"),
    target_arch = "x86_64",
    target_arch = "x86"
  )))]
  {
    write_json_str_body_swar(sink, bytes)
  }
}

#[inline]
fn write_json_str_scalar_tail<S: JsonSink>(
  sink: &mut S,
  bytes: &[u8],
  mut i: usize,
  mut start: usize,
) -> io::Result<()> {
  let len = bytes.len();
  while i < len {
    let b = bytes[i];
    if JSON_ESCAPE_LUT[b as usize] != 0 {
      if i > start {
        sink.push_bytes(&bytes[start..i])?;
      }
      write_escaped_byte(sink, b)?;
      start = i + 1;
    }
    i += 1;
  }
  if start < len {
    sink.push_bytes(&bytes[start..len])?;
  }
  Ok(())
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
fn write_json_str_body_neon<S: JsonSink>(sink: &mut S, bytes: &[u8]) -> io::Result<()> {
  use std::arch::aarch64::{
    vceqq_u8, vcltq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vmaxvq_u8, vorrq_u8,
    vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;
  let mut start = 0usize;

  // SAFETY: NEON is always available on aarch64. Every `vld1q_u8` reads 16 bytes
  // strictly within `bytes[..len]`, and every `pos` decoded from the lane mask
  // satisfies `pos < len`.
  #[allow(unsafe_code)]
  unsafe {
    let v_ctrl = vdupq_n_u8(0x20);
    let v_quote = vdupq_n_u8(b'"');
    let v_bs = vdupq_n_u8(b'\\');

    while i + 64 <= len {
      let v0 = vld1q_u8(ptr.add(i));
      let v1 = vld1q_u8(ptr.add(i + 16));
      let v2 = vld1q_u8(ptr.add(i + 32));
      let v3 = vld1q_u8(ptr.add(i + 48));

      let m0 = vorrq_u8(
        vorrq_u8(vcltq_u8(v0, v_ctrl), vceqq_u8(v0, v_quote)),
        vceqq_u8(v0, v_bs),
      );
      let m1 = vorrq_u8(
        vorrq_u8(vcltq_u8(v1, v_ctrl), vceqq_u8(v1, v_quote)),
        vceqq_u8(v1, v_bs),
      );
      let m2 = vorrq_u8(
        vorrq_u8(vcltq_u8(v2, v_ctrl), vceqq_u8(v2, v_quote)),
        vceqq_u8(v2, v_bs),
      );
      let m3 = vorrq_u8(
        vorrq_u8(vcltq_u8(v3, v_ctrl), vceqq_u8(v3, v_quote)),
        vceqq_u8(v3, v_bs),
      );

      let any = vorrq_u8(vorrq_u8(m0, m1), vorrq_u8(m2, m3));
      if vmaxvq_u8(any) == 0 {
        i += 64;
        continue;
      }

      for (chunk_idx, m) in [m0, m1, m2, m3].into_iter().enumerate() {
        let mut mask = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(
          vreinterpretq_u16_u8(m),
        )));
        if mask != 0 {
          let base = i + chunk_idx * 16;
          while mask != 0 {
            let off = (mask.trailing_zeros() >> 2) as usize;
            let pos = base + off;
            if pos > start {
              sink.push_bytes(&bytes[start..pos])?;
            }
            write_escaped_byte(sink, *bytes.get_unchecked(pos))?;
            start = pos + 1;
            mask &= !(0xFu64 << (off * 4));
          }
        }
      }
      i += 64;
    }

    while i + 16 <= len {
      let v = vld1q_u8(ptr.add(i));
      let m = vorrq_u8(
        vorrq_u8(vcltq_u8(v, v_ctrl), vceqq_u8(v, v_quote)),
        vceqq_u8(v, v_bs),
      );
      let mut mask = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(
        vreinterpretq_u16_u8(m),
      )));
      while mask != 0 {
        let off = (mask.trailing_zeros() >> 2) as usize;
        let pos = i + off;
        if pos > start {
          sink.push_bytes(&bytes[start..pos])?;
        }
        write_escaped_byte(sink, *bytes.get_unchecked(pos))?;
        start = pos + 1;
        mask &= !(0xFu64 << (off * 4));
      }
      i += 16;
    }
  }

  write_json_str_scalar_tail(sink, bytes, i, start)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code)]
unsafe fn write_json_str_body_avx2<S: JsonSink>(sink: &mut S, bytes: &[u8]) -> io::Result<()> {
  use std::arch::x86_64::{
    __m128i, __m256i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8,
    _mm_or_si128, _mm_set1_epi8, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_max_epu8,
    _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;
  let mut start = 0usize;

  // SAFETY: Caller verified AVX2 support. All unaligned loads stay within `bytes[..len]`,
  // and bit indices from movemask are `< 32` / `< 16` so `pos < len`.
  unsafe {
    let v_max_ctrl = _mm256_set1_epi8(0x1F_i8);
    let v_quote = _mm256_set1_epi8(b'"' as i8);
    let v_bs = _mm256_set1_epi8(b'\\' as i8);

    while i + 32 <= len {
      let v = _mm256_loadu_si256(ptr.add(i).cast::<__m256i>());
      let is_ctrl = _mm256_cmpeq_epi8(_mm256_max_epu8(v, v_max_ctrl), v_max_ctrl);
      let is_special = _mm256_or_si256(_mm256_cmpeq_epi8(v, v_quote), _mm256_cmpeq_epi8(v, v_bs));
      let mut mask = _mm256_movemask_epi8(_mm256_or_si256(is_ctrl, is_special)) as u32;
      while mask != 0 {
        let off = mask.trailing_zeros() as usize;
        let pos = i + off;
        if pos > start {
          sink.push_bytes(&bytes[start..pos])?;
        }
        write_escaped_byte(sink, *bytes.get_unchecked(pos))?;
        start = pos + 1;
        mask &= mask - 1;
      }
      i += 32;
    }

    if i + 16 <= len {
      let v_max_ctrl = _mm_set1_epi8(0x1F_i8);
      let v_quote = _mm_set1_epi8(b'"' as i8);
      let v_bs = _mm_set1_epi8(b'\\' as i8);
      let v = _mm_loadu_si128(ptr.add(i).cast::<__m128i>());
      let is_ctrl = _mm_cmpeq_epi8(_mm_max_epu8(v, v_max_ctrl), v_max_ctrl);
      let is_special = _mm_or_si128(_mm_cmpeq_epi8(v, v_quote), _mm_cmpeq_epi8(v, v_bs));
      let mut mask = _mm_movemask_epi8(_mm_or_si128(is_ctrl, is_special)) as u32;
      while mask != 0 {
        let off = mask.trailing_zeros() as usize;
        let pos = i + off;
        if pos > start {
          sink.push_bytes(&bytes[start..pos])?;
        }
        write_escaped_byte(sink, *bytes.get_unchecked(pos))?;
        start = pos + 1;
        mask &= mask - 1;
      }
      i += 16;
    }
  }

  write_json_str_scalar_tail(sink, bytes, i, start)
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "sse2")]
#[allow(unsafe_code)]
unsafe fn write_json_str_body_sse2<S: JsonSink>(sink: &mut S, bytes: &[u8]) -> io::Result<()> {
  #[cfg(target_arch = "x86")]
  use std::arch::x86::{
    __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8, _mm_or_si128,
    _mm_set1_epi8,
  };
  #[cfg(target_arch = "x86_64")]
  use std::arch::x86_64::{
    __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_max_epu8, _mm_movemask_epi8, _mm_or_si128,
    _mm_set1_epi8,
  };

  let len = bytes.len();
  let ptr = bytes.as_ptr();
  let mut i = 0usize;
  let mut start = 0usize;

  // SAFETY: Caller verified SSE2 support. Every `_mm_loadu_si128` reads 16 bytes
  // strictly within `bytes[..len]`, and `off < 16` so `pos < len`.
  unsafe {
    let v_max_ctrl = _mm_set1_epi8(0x1F_i8);
    let v_quote = _mm_set1_epi8(b'"' as i8);
    let v_bs = _mm_set1_epi8(b'\\' as i8);

    while i + 16 <= len {
      let v = _mm_loadu_si128(ptr.add(i).cast::<__m128i>());
      let is_ctrl = _mm_cmpeq_epi8(_mm_max_epu8(v, v_max_ctrl), v_max_ctrl);
      let is_special = _mm_or_si128(_mm_cmpeq_epi8(v, v_quote), _mm_cmpeq_epi8(v, v_bs));
      let mut mask = _mm_movemask_epi8(_mm_or_si128(is_ctrl, is_special)) as u32;
      while mask != 0 {
        let off = mask.trailing_zeros() as usize;
        let pos = i + off;
        if pos > start {
          sink.push_bytes(&bytes[start..pos])?;
        }
        write_escaped_byte(sink, *bytes.get_unchecked(pos))?;
        start = pos + 1;
        mask &= mask - 1;
      }
      i += 16;
    }
  }

  write_json_str_scalar_tail(sink, bytes, i, start)
}

#[cfg(not(any(
  all(target_arch = "aarch64", target_endian = "little"),
  target_arch = "x86_64"
)))]
fn write_json_str_body_swar<S: JsonSink>(sink: &mut S, bytes: &[u8]) -> io::Result<()> {
  const HI_BITS: u64 = 0x8080_8080_8080_8080;
  const LO_BITS: u64 = 0x0101_0101_0101_0101;
  const CTRL_BOUND: u64 = 0x2020_2020_2020_2020;
  const QUOTE_WORD: u64 = 0x2222_2222_2222_2222;
  const BS_WORD: u64 = 0x5C5C_5C5C_5C5C_5C5C;

  let len = bytes.len();
  let mut i = 0usize;
  let mut start = 0usize;

  while i + 8 <= len {
    let chunk: [u8; 8] = bytes[i..i + 8].try_into().unwrap();
    let w = u64::from_ne_bytes(chunk);
    let has_ctrl = w.wrapping_sub(CTRL_BOUND) & !w & HI_BITS;
    let xq = w ^ QUOTE_WORD;
    let has_quote = xq.wrapping_sub(LO_BITS) & !xq & HI_BITS;
    let xb = w ^ BS_WORD;
    let has_bs = xb.wrapping_sub(LO_BITS) & !xb & HI_BITS;
    if (has_ctrl | has_quote | has_bs) == 0 {
      i += 8;
      continue;
    }
    let end = i + 8;
    while i < end {
      let b = bytes[i];
      if JSON_ESCAPE_LUT[b as usize] != 0 {
        if i > start {
          sink.push_bytes(&bytes[start..i])?;
        }
        write_escaped_byte(sink, b)?;
        start = i + 1;
      }
      i += 1;
    }
  }

  write_json_str_scalar_tail(sink, bytes, i, start)
}

/// Specialize Rolldown's `collapse_sourcemaps` to a chain of two maps.
/// Index its tokens by generated line once, then trace the outer map in order.
fn remap_tokens(
  inner: &mut [Mapping],
  outer: impl Iterator<Item = Mapping>,
  name_offset: u32,
  mut emit: impl FnMut(Mapping),
) {
  let mut rows: Vec<&[Mapping]> = vec![&[]; inner.last().map_or(0, |m| m.generated_line as usize)];
  for row in inner.chunk_by_mut(|a, b| a.generated_line == b.generated_line) {
    if !row.is_sorted_by_key(|mapping| mapping.generated_column) {
      // Preserve the order of equal columns for exact-match lookups.
      row.sort_by_key(|mapping| mapping.generated_column);
    }
    rows[row[0].generated_line as usize - 1] = row;
  }

  let mut line = 0;
  let mut has_mapping = false;
  let mut is_mapped = false;
  let mut leading_unmapped = None;
  for mut token in outer {
    if token.generated_line != line {
      line = token.generated_line;
      has_mapping = false;
      is_mapped = false;
      leading_unmapped = None;
    }

    token.original = token.original.and_then(|original| {
      let row = *rows.get(original.original_line.checked_sub(1)? as usize)?;
      let segment = find_segment(row, original.original_column)?;
      let mut traced = segment.original?;
      traced.name_index = traced
        .name_index
        .or_else(|| original.name_index.map(|id| name_offset + id));
      Some(traced)
    });

    if token.original.is_some() {
      if let Some(leading) = leading_unmapped.take() {
        emit(leading);
      }
      emit(token);
      has_mapping = true;
      is_mapped = true;
    } else if is_mapped {
      emit(token);
      is_mapped = false;
    } else if !has_mapping && leading_unmapped.is_none() {
      // Keep a leading gap only if a mapped segment follows on this line.
      leading_unmapped = Some(token);
    }
  }
}

/// At an exact column Rolldown chooses the first duplicate. Otherwise it takes
/// the predecessor, clamping queries before the first column to that segment.
fn find_segment(row: &[Mapping], column: u32) -> Option<&Mapping> {
  let index = match row.binary_search_by_key(&column, |m| m.generated_column) {
    Ok(mut index) => {
      while index > 0 && row[index - 1].generated_column == column {
        index -= 1;
      }
      index
    }
    Err(index) => index.saturating_sub(1),
  };
  row.get(index)
}

impl std::fmt::Debug for SourceMap {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::result::Result<(), std::fmt::Error> {
    let indent = f.width().unwrap_or(0);
    let indent_str = format!("{:indent$}", "", indent = indent);

    write!(
      f,
      "{indent_str}SourceMap::from_json({:?}.to_string()).unwrap()",
      self.to_json()
    )?;

    Ok(())
  }
}

impl Hash for SourceMap {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.file.hash(state);
    self.mappings.hash(state);
    self.sources().hash(state);
    self.sources_content().hash(state);
    self.names().hash(state);
    self.source_root.hash(state);
    self.ignore_list().hash(state);
  }
}

fn deserialize_source_map_tape(
  fields: [Option<simd_json::tape::Value<'_, '_>>; 8],
  storage: &Bytes,
) -> Result<SourceMap> {
  let [
    mappings,
    file,
    sources,
    sources_content,
    names,
    source_root,
    debug_id,
    ignore_list,
  ] = fields;
  let mappings = mappings
    .and_then(|value| value.into_string())
    .map(|text| shared_string(storage, text))
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
  Ok(SourceMap {
    version: 3,
    file: optional_tape_string(file, storage)?,
    sources: shared_slice(optional_tape_strings(sources, storage)?.into_iter()),
    sources_content: shared_slice(
      optional_tape_source_contents(sources_content, storage)?.into_iter(),
    ),
    names: shared_slice(optional_tape_strings(names, storage)?.into_iter()),
    mappings,
    source_root: optional_tape_string(source_root, storage)?,
    debug_id: optional_tape_string(debug_id, storage)?,
    ignore_list: optional_tape_u32s(ignore_list)?
      .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
  })
}

fn optional_tape_string(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Option<BytesStr>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(None);
  };
  value
    .into_string()
    .map(|text| Some(shared_string(storage, text)))
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_tape_strings(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Vec<BytesStr>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut strings = Vec::with_capacity(array.len());
  for value in array.iter() {
    strings.push(if value.is_null() {
      BytesStr::new()
    } else {
      let text = value
        .into_string()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      shared_string(storage, text)
    });
  }
  Ok(strings)
}

fn optional_tape_source_contents(
  value: Option<simd_json::tape::Value<'_, '_>>,
  storage: &Bytes,
) -> Result<Vec<Option<BytesStr>>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut contents = Vec::with_capacity(array.len());
  for value in array.iter() {
    contents.push(optional_tape_string(Some(value), storage)?);
  }
  Ok(contents)
}

fn optional_tape_u32s(value: Option<simd_json::tape::Value<'_, '_>>) -> Result<Option<Vec<u32>>> {
  let Some(value) = value.filter(|value| !value.is_null()) else {
    return Ok(None);
  };
  let array = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut items = Vec::with_capacity(array.len());
  for value in array.iter() {
    items.push(
      value
        .as_u32()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedUnsigned))?,
    );
  }
  Ok(Some(items))
}

fn deserialize_source_map(value: &BorrowedValue<'_>, storage: &Bytes) -> Result<SourceMap> {
  let object = value
    .as_object()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedMap))?;
  let mappings = required_string_field(object, "mappings")?;
  let text = |text| shared_string(storage, text);
  Ok(SourceMap {
    version: 3,
    file: optional_string_field(object, "file")?.map(text),
    sources: shared_slice(optional_string_array_field(object, "sources", storage)?.into_iter()),
    sources_content: shared_slice(
      optional_source_contents_field(object, "sourcesContent", storage)?.into_iter(),
    ),
    names: shared_slice(optional_string_array_field(object, "names", storage)?.into_iter()),
    mappings: text(mappings),
    source_root: optional_string_field(object, "sourceRoot")?.map(text),
    debug_id: optional_string_field(object, "debugId")?.map(text),
    ignore_list: optional_u32_array_field(object, "ignoreList")?
      .map(|items| ThinArc::from_header_and_iter((), items.into_iter())),
  })
}

fn shared_string(storage: &Bytes, text: &str) -> BytesStr {
  // Empty/null array entries may refer to a static empty string.
  if text.is_empty() {
    return BytesStr::new();
  }
  #[allow(unsafe_code)]
  // SAFETY: slice_ref checks that this UTF-8 string is within storage. The slice
  // contains exactly its validated bytes and independently owns their backing.
  unsafe {
    BytesStr::from_utf8_unchecked(storage.slice_ref(text.as_bytes()))
  }
}

fn required_string_field<'a>(
  object: &'a simd_json::borrowed::Object<'a>,
  key: &str,
) -> Result<&'a str> {
  object
    .get(key)
    .and_then(BorrowedValue::as_str)
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_string_field<'a>(
  object: &'a simd_json::borrowed::Object<'a>,
  key: &str,
) -> Result<Option<&'a str>> {
  let Some(value) = object.get(key) else {
    return Ok(None);
  };
  if value.is_null() {
    return Ok(None);
  }
  value
    .as_str()
    .map(Some)
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString).into())
}

fn optional_string_array_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
  storage: &Bytes,
) -> Result<Vec<BytesStr>> {
  let Some(value) = object.get(key) else {
    return Ok(Vec::new());
  };
  if value.is_null() {
    return Ok(Vec::new());
  }
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut strings = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    strings.push(if value.is_null() {
      BytesStr::new()
    } else {
      let text = value
        .as_str()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      shared_string(storage, text)
    });
  }
  Ok(strings)
}

fn optional_source_contents_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
  storage: &Bytes,
) -> Result<Vec<Option<BytesStr>>> {
  let Some(value) = object.get(key).filter(|value| !value.is_null()) else {
    return Ok(Vec::new());
  };
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut contents = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    contents.push(if value.is_null() {
      None
    } else {
      let text = value
        .as_str()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedString))?;
      Some(shared_string(storage, text))
    });
  }
  Ok(contents)
}

fn optional_u32_array_field(
  object: &simd_json::borrowed::Object<'_>,
  key: &str,
) -> Result<Option<Vec<u32>>> {
  let Some(value) = object.get(key) else {
    return Ok(None);
  };
  if value.is_null() {
    return Ok(None);
  }
  let values = value
    .as_array()
    .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedArray))?;
  let mut items = Vec::with_capacity(values.len());
  for value in values.as_slice() {
    items.push(
      value
        .as_u32()
        .ok_or_else(|| simd_json::Error::generic(ErrorType::ExpectedUnsigned))?,
    );
  }
  Ok(Some(items))
}

/// Represent a [Mapping] information of source map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mapping {
  /// Generated line.
  pub generated_line: u32,
  /// Generated column.
  pub generated_column: u32,
  /// Original position information.
  pub original: Option<OriginalLocation>,
}

/// Represent original position information of a [Mapping].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OriginalLocation {
  /// Source index.
  pub source_index: u32,
  /// Original line.
  pub original_line: u32,
  /// Original column.
  pub original_column: u32,
  /// Name index.
  pub name_index: Option<u32>,
}

/// An convenient way to create a [Mapping].
#[macro_export]
macro_rules! m {
  ($gl:expr, $gc:expr, $si:expr, $ol:expr, $oc:expr, $ni:expr) => {{
    let gl: i64 = $gl;
    let gc: i64 = $gc;
    let si: i64 = $si;
    let ol: i64 = $ol;
    let oc: i64 = $oc;
    let ni: i64 = $ni;
    $crate::Mapping {
      generated_line: gl as u32,
      generated_column: gc as u32,
      original: (si >= 0).then(|| $crate::OriginalLocation {
        source_index: si as u32,
        original_line: ol as u32,
        original_column: oc as u32,
        name_index: (ni >= 0).then(|| ni as u32),
      }),
    }
  }};
}

/// An convenient way to create [Mapping]s.
#[macro_export]
macro_rules! mappings {
  ($($mapping:expr),* $(,)?) => {
    ::std::vec![$({
      let mapping = $mapping;
      $crate::m![mapping[0], mapping[1], mapping[2], mapping[3], mapping[4], mapping[5]]
    }),*]
  };
}

#[cfg(test)]
mod tests {
  use super::SourceMap;

  #[test]
  fn should_not_have_sources_content_field_when_it_is_missing() {
    let map = SourceMap::new(
      ";;".into(),
      vec!["a.js".into()],
      vec![None, None, None],
      vec!["".into(), "".into()],
    )
    .to_json();
    assert!(!map.contains("sourcesContent"));
  }

  #[test]
  fn should_reject_source_map_with_garbage_header() {
    let source_map = r#"{"version":3,"sources":["a.js"],"names":[],"mappings":"AAAA"}"#;

    assert!(SourceMap::from_json(format!(")]}}'\n{source_map}")).is_err());
    assert!(SourceMap::from_bytes(format!(")]}}'\r\n{source_map}").into_bytes()).is_err());
  }
}
