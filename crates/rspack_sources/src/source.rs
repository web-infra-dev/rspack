mod json;

use std::{
  any::{Any, TypeId},
  borrow::Cow,
  fmt,
  hash::{Hash, Hasher},
  io::{self, Write},
  sync::{Arc, OnceLock},
};

use bytes::Bytes;
use bytes_str::BytesStr;
use serde::{Serialize, Serializer};
use simd_json::{
  BorrowedValue, ErrorType,
  prelude::{TypedScalarValue, ValueAsArray, ValueAsObject, ValueAsScalar, ValueIntoString},
};
use triomphe::ThinArc;

use crate::{
  CachedSource, ConcatSource, RawBufferSource, ReplaceSource, Result,
  decoder::MappingsDecoder,
  encoder::{MappingsEncoder, create_encoder},
  helpers::{Chunks, StreamChunks, encode_mappings},
};

/// An alias for `Box<dyn Source>`.
pub type BoxSource = Arc<dyn Source>;

/// Whether a built-in source returns a Buffer without materializing its content.
pub fn is_buffer_source(source: &dyn Source) -> bool {
  let source = source.as_any();
  if source.is::<RawBufferSource>() {
    return true;
  }
  if let Some(source) = source.downcast_ref::<CachedSource>() {
    // CachedSource only preserves Buffer output for a directly wrapped RawBufferSource.
    return source.inner().as_ref().as_any().is::<RawBufferSource>();
  }
  if let Some(source) = source.downcast_ref::<ConcatSource>() {
    return matches!(source.children(), [child] if is_buffer_source(child.as_ref()));
  }
  if let Some(source) = source.downcast_ref::<ReplaceSource>() {
    return source.replacements().is_empty() && is_buffer_source(source.inner().as_ref());
  }
  false
}

/// A unified representation for source content that can be either text or binary data.
///
/// `SourceValue` provides a flexible way to handle source content regardless of whether
/// it's originally stored as a string or raw bytes. This is particularly useful for
/// build tools and bundlers that need to process various types of source files.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub enum SourceValue<'a> {
  /// Text content stored as a UTF-8 string.
  String(
    // Use the typed Cow adapter: this value can contain a temporary borrow.
    #[cfg_attr(allocative, allocative(visit = rspack_allocative::Allocative::visit))] Cow<'a, str>,
  ),
  /// Binary content stored as raw bytes.
  Buffer(
    #[cfg_attr(allocative, allocative(visit = rspack_allocative::Allocative::visit))] Cow<'a, [u8]>,
  ),
}

impl<'a> SourceValue<'a> {
  /// Convert the source value to a string using lossy UTF-8 conversion.
  ///
  /// This method converts both string and buffer variants to `Cow<str>`.
  /// For buffer data that contains invalid UTF-8 sequences, replacement
  /// characters (�) will be used in place of invalid sequences.
  pub fn into_string_lossy(self) -> Cow<'a, str> {
    match self {
      SourceValue::String(cow) => cow,
      SourceValue::Buffer(cow) => match cow {
        Cow::Borrowed(bytes) => String::from_utf8_lossy(bytes),
        Cow::Owned(bytes) => {
          match String::from_utf8_lossy(&bytes) {
            Cow::Borrowed(_) => {
              // SAFETY: When `String::from_utf8_lossy` returns `Cow::Borrowed(_)`,
              // it guarantees that the input slice contains only valid UTF-8 bytes.
              // Since we're operating on the exact same `bytes` that were just
              // validated by `from_utf8_lossy`, we can safely skip the UTF-8
              // validation in `String::from_utf8_unchecked`.
              //
              // This optimization avoids the redundant UTF-8 validation that would
              // occur if we used `String::from_utf8(bytes).unwrap()` or similar.
              #[allow(unsafe_code)]
              Cow::Owned(unsafe { String::from_utf8_unchecked(bytes) })
            }
            Cow::Owned(s) => Cow::Owned(s),
          }
        }
      },
    }
  }

  /// Get a reference to the source content as bytes.
  ///
  /// This method provides access to the raw byte representation of the source
  /// content regardless of whether it was originally stored as a string or buffer.
  pub fn as_bytes(&self) -> &[u8] {
    match self {
      SourceValue::String(cow) => cow.as_bytes(),
      SourceValue::Buffer(cow) => cow.as_ref(),
    }
  }

  /// Convert the source value into bytes.
  ///
  /// This method consumes the `SourceValue` and converts it to `Cow<'a, [u8]>`,
  /// providing the most efficient representation possible while preserving
  /// the original borrowing relationships.
  pub fn into_bytes(self) -> Cow<'a, [u8]> {
    match self {
      SourceValue::String(cow) => match cow {
        Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
        Cow::Owned(s) => Cow::Owned(s.into_bytes()),
      },
      SourceValue::Buffer(cow) => cow,
    }
  }

  /// Check if the source value contains binary data.
  ///
  /// Returns `true` if this `SourceValue` is a `Buffer` variant containing
  /// raw bytes, `false` if it's a `String` variant containing text data.
  pub fn is_buffer(&self) -> bool {
    matches!(self, SourceValue::Buffer(_))
  }

  /// Returns `true` if `self` has a length of zero bytes.
  pub fn is_empty(&self) -> bool {
    match self {
      SourceValue::String(string) => string.is_empty(),
      SourceValue::Buffer(buffer) => buffer.is_empty(),
    }
  }
}

/// [Source] abstraction, [webpack-sources docs](https://github.com/webpack/webpack-sources/#source).
pub trait Source: StreamChunks + DynHash + AsAny + DynEq + fmt::Debug + Sync + Send {
  /// Get the source code.
  fn source(&self) -> SourceValue<'_>;

  /// Return a lightweight "rope" view of the source as borrowed string slices.
  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str));

  /// Get the source buffer.
  fn buffer(&self) -> Cow<'_, [u8]>;

  /// Get the size of the source.
  fn size(&self) -> usize;

  /// Whether this source may have original mappings. The default is conservative.
  /// Return `false` only if `map()` always returns `None` and streamed
  /// chunks never have original locations.
  fn mapped(&self) -> bool {
    true
  }

  /// Get an independently owned [SourceMap] that can outlive the source.
  fn map(&self, options: &MapOptions) -> Option<SourceMap>;

  /// Update hash based on the source.
  fn update_hash(&self, state: &mut dyn Hasher) {
    self.dyn_hash(state);
  }

  /// Writes the source into a writer, preferably a `std::io::BufWriter<std::io::Write>`.
  fn to_writer(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()>;
}

impl Source for BoxSource {
  #[inline]
  fn source(&self) -> SourceValue<'_> {
    self.as_ref().source()
  }

  #[inline]
  fn rope<'a>(&'a self, on_chunk: &mut dyn FnMut(&'a str)) {
    self.as_ref().rope(on_chunk)
  }

  #[inline]
  fn buffer(&self) -> Cow<'_, [u8]> {
    self.as_ref().buffer()
  }

  #[inline]
  fn size(&self) -> usize {
    self.as_ref().size()
  }

  #[inline]
  fn mapped(&self) -> bool {
    self.as_ref().mapped()
  }

  #[inline]
  fn map(&self, options: &MapOptions) -> Option<SourceMap> {
    self.as_ref().map(options)
  }

  #[inline]
  fn to_writer(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()> {
    self.as_ref().to_writer(writer)
  }
}

impl StreamChunks for BoxSource {
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a> {
    self.as_ref().stream_chunks()
  }
}

// for `updateHash`
pub trait DynHash {
  fn dyn_hash(&self, state: &mut dyn Hasher);
}

impl<H: Hash> DynHash for H {
  fn dyn_hash(&self, mut state: &mut dyn Hasher) {
    self.hash(&mut state);
  }
}

impl Hash for dyn Source {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.dyn_hash(state)
  }
}

pub trait AsAny {
  fn as_any(&self) -> &dyn Any;
}

impl<T: Any> AsAny for T {
  fn as_any(&self) -> &dyn Any {
    self
  }
}

pub trait DynEq {
  fn dyn_eq(&self, other: &dyn Any) -> bool;
  fn type_id(&self) -> TypeId;
}

impl<E: Eq + Any> DynEq for E {
  fn dyn_eq(&self, other: &dyn Any) -> bool {
    if let Some(other) = other.downcast_ref::<E>() {
      self == other
    } else {
      false
    }
  }

  fn type_id(&self) -> TypeId {
    TypeId::of::<E>()
  }
}

impl PartialEq for dyn Source {
  fn eq(&self, other: &Self) -> bool {
    if self.as_any().type_id() != other.as_any().type_id() {
      return false;
    }
    self.dyn_eq(other.as_any())
  }
}

impl Eq for dyn Source {}

/// Extension methods for [Source].
pub trait SourceExt {
  /// An alias for [BoxSource::from].
  fn boxed(self) -> BoxSource;
}

impl<T: Source + 'static> SourceExt for T {
  fn boxed(mut self) -> BoxSource {
    if let Some(source) = self.as_any().downcast_ref::<BoxSource>() {
      return source.clone();
    }
    // The replacement list cannot be mutated after the source is shared.
    // Compact it here instead of adding interior mutability to source()/map().
    if let Some(source) = (&mut self as &mut dyn Any).downcast_mut::<ReplaceSource>() {
      source.shrink_to_fit();
    }
    Arc::from(self)
  }
}

/// Options for [Source::map].
#[derive(Debug, Clone)]
pub struct MapOptions {
  /// Whether have columns info in generated [SourceMap] mappings.
  pub columns: bool,
  /// Whether the source will have changes, internal used for `ReplaceSource`, etc.
  pub(crate) final_source: bool,
}

impl Default for MapOptions {
  fn default() -> Self {
    Self {
      columns: true,
      final_source: false,
    }
  }
}

impl MapOptions {
  /// Create [MapOptions] with columns.
  pub fn new(columns: bool) -> Self {
    Self {
      columns,
      ..Default::default()
    }
  }
}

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

/// A source map's VLQ string or ordered generated mapping positions.
#[derive(Clone)]
pub struct SourceMapMappings(MappingStorage);

#[derive(Clone)]
enum MappingStorage {
  Encoded(BytesStr),
  EncodedVlq(BytesStr),
  Decoded(Arc<DecodedMappings>),
  Compact(Arc<CompactMappings>),
}

struct DecodedMappings {
  mappings: Vec<MappingToken>,
  encoded: OnceLock<BytesStr>,
}

// A valid source or name index addresses a string table entry. Reserve
// u32::MAX for an absent entry, keeping each token to six words.
pub(crate) struct MappingToken {
  pub(crate) generated_line: u32,
  pub(crate) generated_column: u32,
  pub(crate) source_index: u32,
  pub(crate) original_line: u32,
  pub(crate) original_column: u32,
  pub(crate) name_index: u32,
}

impl MappingToken {
  fn is_redundant(previous: Option<&Self>, mapping: &Mapping) -> bool {
    let active = previous.filter(|token| {
      token.generated_line == mapping.generated_line && token.source_index != u32::MAX
    });
    // Preserve the full VLQ encoder's redundant-segment filter.
    match (active, mapping.original) {
      (None, None) => true,
      (Some(token), None) => token.generated_column == mapping.generated_column,
      (Some(token), Some(original)) => {
        token.source_index == original.source_index
          && token.original_line == original.original_line
          && token.original_column == original.original_column
          && token.name_index == u32::MAX
          && original.name_index.is_none()
      }
      (None, Some(_)) => false,
    }
  }

  fn mapping(&self) -> Mapping {
    Mapping {
      generated_line: self.generated_line,
      generated_column: self.generated_column,
      original: (self.source_index != u32::MAX).then(|| OriginalLocation {
        source_index: self.source_index,
        original_line: self.original_line,
        original_column: self.original_column,
        name_index: (self.name_index != u32::MAX).then_some(self.name_index),
      }),
    }
  }
}

impl From<Mapping> for MappingToken {
  fn from(mapping: Mapping) -> Self {
    let original = mapping.original;
    Self {
      generated_line: mapping.generated_line,
      generated_column: mapping.generated_column,
      source_index: original.map_or(u32::MAX, |location| location.source_index),
      original_line: original.map_or(0, |location| location.original_line),
      original_column: original.map_or(0, |location| location.original_column),
      name_index: original
        .and_then(|location| location.name_index)
        .unwrap_or(u32::MAX),
    }
  }
}

#[derive(Default)]
pub(crate) struct DecodedMappingsBuilder {
  tokens: Vec<MappingToken>,
}

impl DecodedMappingsBuilder {
  #[inline]
  pub(crate) fn push(&mut self, mapping: Mapping) {
    if !MappingToken::is_redundant(self.tokens.last(), &mapping) {
      self.tokens.push(mapping.into());
    }
  }

  pub(crate) fn finish(self) -> SourceMapMappings {
    if self.tokens.is_empty() {
      return BytesStr::new().into();
    }
    SourceMapMappings(MappingStorage::Decoded(Arc::new(DecodedMappings {
      mappings: self.tokens,
      encoded: OnceLock::new(),
    })))
  }
}

// Chunk maps generally have narrow columns and local table ids. A line
// delta also fits when the chunk has more than u16::MAX lines.
pub(crate) struct CompactMapping {
  pub(crate) line_delta: u16,
  pub(crate) generated_column: u16,
  pub(crate) source_index: u16,
  pub(crate) original_line: u16,
  pub(crate) original_column: u16,
  pub(crate) name_index: u16,
}

impl CompactMapping {
  fn new(token: &MappingToken, line: u32) -> Option<Self> {
    let compact_index = |index| {
      if index == u32::MAX {
        Some(u16::MAX)
      } else {
        u16::try_from(index).ok().filter(|&index| index != u16::MAX)
      }
    };
    Some(Self {
      line_delta: u16::try_from(token.generated_line.checked_sub(line)?).ok()?,
      generated_column: u16::try_from(token.generated_column).ok()?,
      source_index: compact_index(token.source_index)?,
      original_line: u16::try_from(token.original_line).ok()?,
      original_column: u16::try_from(token.original_column).ok()?,
      name_index: compact_index(token.name_index)?,
    })
  }
}

struct CompactMappingIter<'a> {
  tokens: std::slice::Iter<'a, CompactMapping>,
  line: u32,
}

impl<'a> CompactMappingIter<'a> {
  fn new(tokens: &'a [CompactMapping]) -> Self {
    Self {
      tokens: tokens.iter(),
      line: 1,
    }
  }
}

impl Iterator for CompactMappingIter<'_> {
  type Item = Mapping;

  #[inline]
  fn next(&mut self) -> Option<Mapping> {
    let token = self.tokens.next()?;
    self.line += u32::from(token.line_delta);
    Some(Mapping {
      generated_line: self.line,
      generated_column: u32::from(token.generated_column),
      original: (token.source_index != u16::MAX).then(|| OriginalLocation {
        source_index: u32::from(token.source_index),
        original_line: u32::from(token.original_line),
        original_column: u32::from(token.original_column),
        name_index: (token.name_index != u16::MAX).then_some(u32::from(token.name_index)),
      }),
    })
  }
}

struct CompactMappings {
  tokens: Box<[CompactMapping]>,
  encoded: OnceLock<BytesStr>,
}

#[derive(Default)]
pub(crate) struct CompactMappingsBuilder {
  tokens: Vec<CompactMapping>,
  last: Option<MappingToken>,
  fallback: Option<MappingsEncoder>,
}

impl CompactMappingsBuilder {
  pub(crate) fn push(&mut self, mapping: Mapping) {
    if let Some(encoder) = &mut self.fallback {
      encoder.encode(&mapping);
      return;
    }
    if MappingToken::is_redundant(self.last.as_ref(), &mapping) {
      return;
    }
    let token = MappingToken::from(mapping);
    let line = self.last.as_ref().map_or(1, |last| last.generated_line);
    if let Some(compact) = CompactMapping::new(&token, line) {
      self.tokens.push(compact);
      self.last = Some(token);
      return;
    }
    // A wide location would require a second representation for the whole
    // chunk. Resume normal VLQ encoding to keep that case compact.
    let mut encoder = create_encoder(true);
    CompactMappingIter::new(&std::mem::take(&mut self.tokens))
      .for_each(|mapping| encoder.encode(&mapping));
    encoder.encode(&mapping);
    self.fallback = Some(encoder);
  }

  pub(crate) fn finish(self) -> SourceMapMappings {
    if let Some(mut encoder) = self.fallback {
      return SourceMapMappings::from_encoder(encoder.drain());
    }
    if self.tokens.is_empty() {
      return BytesStr::new().into();
    }
    SourceMapMappings(MappingStorage::Compact(Arc::new(CompactMappings {
      tokens: self.tokens.into_boxed_slice(),
      encoded: OnceLock::new(),
    })))
  }
}

impl SourceMapMappings {
  /// Use only for text from a mappings encoder, whose alphabet is JSON-safe.
  pub(crate) fn from_encoder(encoded: String) -> Self {
    Self(MappingStorage::EncodedVlq(encoded.into()))
  }

  /// Keep ordered code-generator positions in memory for composition.
  ///
  /// Lines are one-based, columns are zero-based UTF-16 offsets, and source
  /// and name indices must refer to entries in the map's string tables.
  pub fn from_decoded(mappings: impl Iterator<Item = Mapping>) -> Self {
    let (lower, upper) = mappings.size_hint();
    let mut builder = DecodedMappingsBuilder {
      tokens: Vec::with_capacity(upper.unwrap_or(lower)),
    };
    mappings.for_each(|mapping| builder.push(mapping));
    builder.finish()
  }

  pub(crate) fn is_empty(&self) -> bool {
    match &self.0 {
      MappingStorage::Encoded(mappings) | MappingStorage::EncodedVlq(mappings) => {
        mappings.is_empty()
      }
      MappingStorage::Decoded(decoded) => decoded.mappings.is_empty(),
      MappingStorage::Compact(compact) => compact.tokens.is_empty(),
    }
  }

  pub(crate) fn encoded(&self) -> &BytesStr {
    match &self.0 {
      MappingStorage::Encoded(mappings) | MappingStorage::EncodedVlq(mappings) => mappings,
      MappingStorage::Compact(compact) => compact
        .encoded
        .get_or_init(|| encode_mappings(CompactMappingIter::new(&compact.tokens)).into()),
      MappingStorage::Decoded(decoded) => decoded
        .encoded
        .get_or_init(|| encode_mappings(decoded.mappings.iter().map(MappingToken::mapping)).into()),
    }
  }
}

impl Serialize for SourceMapMappings {
  fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(self.encoded())
  }
}

impl PartialEq for SourceMapMappings {
  fn eq(&self, other: &Self) -> bool {
    self.encoded() == other.encoded()
  }
}

impl Eq for SourceMapMappings {}

impl From<BytesStr> for SourceMapMappings {
  fn from(encoded: BytesStr) -> Self {
    Self(MappingStorage::Encoded(encoded))
  }
}

impl From<String> for SourceMapMappings {
  fn from(encoded: String) -> Self {
    BytesStr::from_string(encoded).into()
  }
}

enum MappingIter<'a> {
  Encoded(MappingsDecoder<'a>),
  Decoded(std::slice::Iter<'a, MappingToken>),
  Compact(CompactMappingIter<'a>),
}

impl Iterator for MappingIter<'_> {
  type Item = Mapping;

  #[inline]
  fn next(&mut self) -> Option<Mapping> {
    match self {
      Self::Encoded(decoder) => decoder.next(),
      Self::Decoded(mappings) => mappings.next().map(MappingToken::mapping),
      Self::Compact(mappings) => mappings.next(),
    }
  }

  #[inline]
  fn for_each<F: FnMut(Mapping)>(self, f: F) {
    match self {
      Self::Encoded(decoder) => decoder.for_each(f),
      Self::Decoded(mappings) => mappings.map(MappingToken::mapping).for_each(f),
      Self::Compact(mappings) => mappings.for_each(f),
    }
  }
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
  pub(crate) mappings: SourceMapMappings,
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
    Self::new_with_mappings(mappings.into(), sources, sources_content, names)
  }

  /// Create a source map with mappings supplied by a code generator.
  pub fn new_with_mappings(
    mappings: SourceMapMappings,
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
  pub(crate) fn numeric_mappings(&self) -> Option<&[MappingToken]> {
    if let MappingStorage::Decoded(decoded) = &self.mappings.0 {
      Some(&decoded.mappings)
    } else {
      None
    }
  }

  pub(crate) fn compact_mappings(&self) -> Option<&[CompactMapping]> {
    if let MappingStorage::Compact(compact) = &self.mappings.0 {
      Some(&compact.tokens)
    } else {
      None
    }
  }

  /// Get the decoded mappings.
  pub fn decoded_mappings(&self) -> impl Iterator<Item = Mapping> + '_ {
    match &self.mappings.0 {
      MappingStorage::Encoded(mappings) | MappingStorage::EncodedVlq(mappings) => {
        MappingIter::Encoded(MappingsDecoder::new(mappings))
      }
      MappingStorage::Compact(compact) => {
        MappingIter::Compact(CompactMappingIter::new(&compact.tokens))
      }
      MappingStorage::Decoded(decoded) => MappingIter::Decoded(decoded.mappings.iter()),
    }
  }

  /// Get the encoded mappings.
  pub fn mappings(&self) -> &str {
    self.mappings.encoded()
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
    match &mut self.mappings.0 {
      MappingStorage::Encoded(mappings) | MappingStorage::EncodedVlq(mappings) => {
        shrink_string(mappings)
      }
      MappingStorage::Decoded(_) | MappingStorage::Compact(_) => {
        let mut mappings = self.mappings.encoded().clone();
        self.mappings = BytesStr::new().into();
        shrink_string(&mut mappings);
        self.mappings = SourceMapMappings(MappingStorage::EncodedVlq(mappings));
      }
    }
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
    size += self.mappings().len() + 14; // "mappings":"...",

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
    self.mappings.encoded().hash(state);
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
    mappings: mappings.into(),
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
    mappings: text(mappings).into(),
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
  use std::collections::HashMap;

  use super::*;
  use crate::{
    CachedSource, ConcatSource, OriginalSource, RawBufferSource, RawStringSource, ReplaceSource,
    SourceMapSource, WithoutOriginalOptions,
  };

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

  #[test]
  fn hash_available() {
    let mut state = twox_hash::XxHash64::default();
    RawStringSource::from("a").hash(&mut state);
    OriginalSource::new("b", "").hash(&mut state);
    SourceMapSource::new(WithoutOriginalOptions {
      value: "c",
      name: "",
      source_map: SourceMap::from_json("{\"mappings\": \";\"}".to_string()).unwrap(),
    })
    .hash(&mut state);
    ConcatSource::new([RawStringSource::from("d")]).hash(&mut state);
    CachedSource::new(RawStringSource::from("e")).hash(&mut state);
    ReplaceSource::new(RawStringSource::from("f")).hash(&mut state);
    RawStringSource::from("g").boxed().hash(&mut state);
    RawStringSource::from_static("a").hash(&mut state);
    RawBufferSource::from("a".as_bytes()).hash(&mut state);
    (&RawStringSource::from("h") as &dyn Source).hash(&mut state);
    ReplaceSource::new(RawStringSource::from("i").boxed()).hash(&mut state);
    assert_eq!(format!("{:x}", state.finish()), "1f41150b3252c34b");
  }

  #[test]
  fn eq_available() {
    assert_eq!(RawStringSource::from("a"), RawStringSource::from("a"));
    assert_eq!(
      RawStringSource::from_static("a"),
      RawStringSource::from_static("a")
    );
    assert_eq!(
      RawBufferSource::from("a".as_bytes()),
      RawBufferSource::from("a".as_bytes())
    );
    assert_eq!(OriginalSource::new("b", ""), OriginalSource::new("b", ""));
    assert_eq!(
      SourceMapSource::new(WithoutOriginalOptions {
        value: "c",
        name: "",
        source_map: SourceMap::from_json("{\"mappings\": \";\"}".to_string()).unwrap(),
      }),
      SourceMapSource::new(WithoutOriginalOptions {
        value: "c",
        name: "",
        source_map: SourceMap::from_json("{\"mappings\": \";\"}".to_string()).unwrap(),
      })
    );
    assert_eq!(
      ConcatSource::new([RawStringSource::from("d")]),
      ConcatSource::new([RawStringSource::from("d")])
    );
    assert_eq!(
      CachedSource::new(RawStringSource::from("e")),
      CachedSource::new(RawStringSource::from("e"))
    );
    assert_eq!(
      ReplaceSource::new(RawStringSource::from("f")),
      ReplaceSource::new(RawStringSource::from("f"))
    );
    assert_eq!(
      &RawStringSource::from("g").boxed(),
      &RawStringSource::from("g").boxed()
    );
    assert_eq!(
      (&RawStringSource::from("h") as &dyn Source),
      (&RawStringSource::from("h") as &dyn Source)
    );
    assert_eq!(
      ReplaceSource::new(RawStringSource::from("i").boxed()),
      ReplaceSource::new(RawStringSource::from("i").boxed())
    );
    assert_eq!(
      CachedSource::new(RawStringSource::from("j").boxed()),
      CachedSource::new(RawStringSource::from("j").boxed())
    );
  }

  #[test]
  fn box_dyn_source_use_hashmap_available() {
    let mut map = HashMap::new();
    let a = RawStringSource::from("a").boxed();
    map.insert(a.clone(), a.clone());
    assert_eq!(map.get(&a).unwrap(), &a);
  }

  #[test]
  #[allow(suspicious_double_ref_op)]
  fn ref_dyn_source_use_hashmap_available() {
    let mut map = HashMap::new();
    let a = &RawStringSource::from("a") as &dyn Source;
    map.insert(a, a);
    assert_eq!(map.get(&a).unwrap(), &a);
  }

  #[test]
  fn to_writer() {
    let sources = ConcatSource::new([RawStringSource::from("a"), RawStringSource::from("b")]);
    let mut writer = std::io::BufWriter::new(Vec::new());
    let result = sources.to_writer(&mut writer);
    assert!(result.is_ok());
    assert_eq!(
      String::from_utf8(writer.into_inner().unwrap()).unwrap(),
      "ab"
    );
  }
}
