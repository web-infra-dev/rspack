use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  io::{self, Write},
};

use bytes::Bytes;
use bytes_str::BytesStr;
use memchr::memchr2;
use rayon::prelude::*;
use serde::{Serialize, Serializer};
use simd_json::{BorrowedValue, ErrorType, prelude::*};
use triomphe::ThinArc;

use crate::{Result, helpers::decode_mappings};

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

const SOURCE_CHUNK_SIZE: usize = 256;
const PARALLEL_MAPPINGS_COUNT: usize = 32_768;

fn write_quoted_string(out: &mut Vec<u8>, value: &str) {
  simd_json::to_writer(out, value).expect("serialize source map string into Vec");
}

fn has_many_mappings(mappings: &str) -> bool {
  let bytes = mappings.as_bytes();
  // Each nonempty segment needs a byte and, except for the first, a separator.
  if bytes.len() < 2 * PARALLEL_MAPPINGS_COUNT - 1 || memchr2(b',', b';', bytes).is_none() {
    return false;
  }

  let separator = |byte| u32::from(byte == b',') | u32::from(byte == b';');
  let mut count = 1 - separator(bytes[bytes.len() - 1]) as usize;
  // Count segments ending at a separator, skipping empty lines and segments.
  // Scan in blocks so the sum can vectorize and stop at the threshold.
  for (current, next) in bytes[..bytes.len() - 1]
    .chunks(4096)
    .zip(bytes[1..].chunks(4096))
  {
    count += current
      .iter()
      .zip(next)
      .map(|(&byte, &next)| (1 - separator(byte)) & separator(next))
      .sum::<u32>() as usize;
    if count >= PARALLEL_MAPPINGS_COUNT {
      return true;
    }
  }
  false
}

// This grouping and `SourceMap::encode_large_map` are adapted from Rolldown's
// parallel source map encoder.
// https://github.com/rolldown/rolldown/blob/68f81dd36696de00b823628357e18f7a3032a284/crates/rolldown/src/utils/process_code_and_sourcemap.rs#L233-L384
// Copyright (c) 2024-present VoidZero Inc. & Contributors
// The adapted portions are licensed under the MIT terms in this crate's LICENSE.
fn encode_string_chunks<T: Sync>(
  items: &[T],
  parallel_threshold: usize,
  as_str: impl Fn(&T) -> Option<&str> + Sync,
) -> Vec<Vec<u8>> {
  let encode_chunk = |(chunk_index, chunk): (usize, &[T])| {
    let raw_len: usize = chunk
      .iter()
      .map(|item| as_str(item).map_or(4, str::len))
      .sum();
    let mut out = Vec::with_capacity(raw_len + raw_len / 8 + chunk.len() * 3 + 1);
    for (index, item) in chunk.iter().enumerate() {
      if index != 0 || chunk_index != 0 {
        out.push(b',');
      }
      if let Some(value) = as_str(item) {
        write_quoted_string(&mut out, value);
      } else {
        out.extend_from_slice(b"null");
      }
    }
    out
  };

  if items.is_empty() {
    Vec::new()
  } else if items.len() >= parallel_threshold {
    items
      .par_chunks(SOURCE_CHUNK_SIZE)
      .enumerate()
      .map(encode_chunk)
      .collect()
  } else {
    vec![encode_chunk((0, items))]
  }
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
    simd_json::to_writer(writer, self).map_err(io::Error::other)
  }

  /// Generate a source map as a JSON string.
  pub fn to_json(&self) -> String {
    let out = if self.sources().len() >= SOURCE_CHUNK_SIZE || has_many_mappings(self.mappings()) {
      self.encode_large_map()
    } else {
      let mut out = Vec::with_capacity(self.json_size_hint());
      self
        .write_json(&mut out)
        .expect("serialize source map into Vec");
      out.into_boxed_slice().into_vec()
    };

    // SAFETY: Both paths write UTF-8 JSON.
    #[allow(unsafe_code)]
    unsafe {
      String::from_utf8_unchecked(out)
    }
  }

  fn encode_large_map(&self) -> Vec<u8> {
    let has_sources_content = !is_all_none(&self.sources_content);
    let mappings = self.mappings();
    let (escaped_mappings, (names, (sources, sources_content))) = rayon::join(
      || {
        // Generated VLQ can be copied directly. Maps from JSON can contain
        // arbitrary strings, so check whether they need escaping first.
        let escape_flags = mappings.bytes().fold(0, |flags, byte| {
          flags | u8::from(matches!(byte, 0..=0x1f | b'"' | b'\\'))
        });
        (escape_flags != 0).then(|| {
          let mut out = Vec::with_capacity(mappings.len() + 2);
          write_quoted_string(&mut out, mappings);
          out
        })
      },
      || {
        rayon::join(
          || {
            encode_string_chunks(self.names(), 2 * SOURCE_CHUNK_SIZE, |name| {
              Some(name.as_str())
            })
          },
          || {
            rayon::join(
              || {
                encode_string_chunks(self.sources(), SOURCE_CHUNK_SIZE, |source| {
                  Some(source.as_str())
                })
              },
              || {
                if has_sources_content {
                  encode_string_chunks(self.sources_content(), SOURCE_CHUNK_SIZE, Option::as_deref)
                } else {
                  Vec::new()
                }
              },
            )
          },
        )
      },
    );

    let mut prefix = Vec::with_capacity(256);
    let mut number = itoa::Buffer::new();
    prefix.extend_from_slice(b"{\"version\":");
    prefix.extend_from_slice(number.format(self.version).as_bytes());
    if let Some(file) = self.file() {
      prefix.extend_from_slice(b",\"file\":");
      write_quoted_string(&mut prefix, file);
    }

    let mut suffix = Vec::with_capacity(128);
    if let Some(source_root) = self.source_root() {
      suffix.extend_from_slice(b",\"sourceRoot\":");
      write_quoted_string(&mut suffix, source_root);
    }
    if let Some(debug_id) = self.get_debug_id() {
      suffix.extend_from_slice(b",\"debugId\":");
      write_quoted_string(&mut suffix, debug_id);
    }
    if let Some(ignore_list) = self.ignore_list() {
      suffix.extend_from_slice(b",\"ignoreList\":");
      simd_json::to_writer(&mut suffix, ignore_list).expect("serialize ignoreList into Vec");
    }
    suffix.push(b'}');

    let sources_header = b",\"sources\":[";
    let contents_header = if has_sources_content {
      b"],\"sourcesContent\":[".as_slice()
    } else {
      b""
    };
    let names_header = b"],\"names\":[";
    let mappings_header = b"],\"mappings\":";
    let mappings_len = escaped_mappings
      .as_ref()
      .map_or(mappings.len() + 2, Vec::len);
    let total_len = prefix.len()
      + sources_header.len()
      + sources.iter().map(Vec::len).sum::<usize>()
      + contents_header.len()
      + sources_content.iter().map(Vec::len).sum::<usize>()
      + names_header.len()
      + names.iter().map(Vec::len).sum::<usize>()
      + mappings_header.len()
      + mappings_len
      + suffix.len();

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&prefix);
    out.extend_from_slice(sources_header);
    for chunk in sources {
      out.extend_from_slice(&chunk);
    }
    out.extend_from_slice(contents_header);
    for chunk in sources_content {
      out.extend_from_slice(&chunk);
    }
    out.extend_from_slice(names_header);
    for chunk in names {
      out.extend_from_slice(&chunk);
    }
    out.extend_from_slice(mappings_header);
    if let Some(escaped_mappings) = escaped_mappings {
      out.extend_from_slice(&escaped_mappings);
    } else {
      out.push(b'"');
      out.extend_from_slice(mappings.as_bytes());
      out.push(b'"');
    }
    out.extend_from_slice(&suffix);
    debug_assert_eq!(out.len(), total_len);
    out
  }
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
