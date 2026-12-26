use core::str;
use std::{
  borrow::Cow,
  cell::{OnceCell, RefCell},
};

use bytes_str::BytesStr;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  MapOptions, SourceMap,
  decoder::MappingsDecoder,
  encoder::{LineMappingEnd, MappingsEncoder, create_encoder},
  line_index::LineIndex,
  linear_map::LinearMap,
  source_content_lines::SourceContentLines,
  source_map::{Mapping, OriginalLocation, shared_slice},
};

pub fn get_map<'a>(chunks: &dyn Chunks<'a>, options: &MapOptions) -> Option<SourceMap> {
  let mut mappings_encoder = create_encoder(options.columns);
  let mut sources: Vec<BytesStr> = Vec::new();
  let mut sources_content: Vec<Option<BytesStr>> = Vec::new();
  let mut names: Vec<BytesStr> = Vec::new();

  chunks.stream(
    &MapOptions {
      columns: options.columns,
      final_source: true,
    },
    // on_chunk
    &mut |_, mapping| {
      mappings_encoder.encode(&mapping);
    },
    // on_source
    &mut |source_index, source, source_content| {
      let source_index = source_index as usize;
      if sources.len() <= source_index {
        sources.resize(source_index + 1, BytesStr::new());
      }
      sources[source_index] = source.clone();
      if let Some(source_content) = source_content {
        if sources_content.len() <= source_index {
          sources_content.resize(source_index + 1, None);
        }
        sources_content[source_index] = Some(source_content.clone());
      }
    },
    // on_name
    &mut |name_index, name| {
      if !options.columns {
        return;
      }
      let name_index = name_index as usize;
      if names.len() <= name_index {
        names.resize(name_index + 1, BytesStr::new());
      }
      names[name_index] = name.clone();
    },
  );
  if !sources_content.is_empty() {
    sources_content.resize(sources.len(), None);
  }
  let mappings = mappings_encoder.drain();
  if mappings.is_empty() {
    return None;
  }
  Some(SourceMap {
    version: 3,
    file: None,
    mappings: mappings.into(),
    sources: shared_slice(sources.into_iter()),
    sources_content: shared_slice(sources_content.into_iter()),
    names: shared_slice(names.into_iter()),
    source_root: None,
    debug_id: None,
    ignore_list: None,
  })
}

/// A trait for processing source code chunks and generating source maps.
///
/// This trait provides the core functionality for streaming through source code chunks
/// while building source map information. It's designed to handle the transformation
/// of source code into mappings that connect generated code positions to original
/// source positions.
pub trait Chunks<'source> {
  /// Streams through source code chunks and generates source map information.
  ///
  /// This method processes the source code in chunks, calling the provided callbacks
  /// for each chunk, source reference, and name reference encountered. It's the core
  /// method for building source maps during code transformation.
  fn stream<'chunk>(
    &'chunk self,
    options: &MapOptions,
    on_chunk: crate::helpers::OnChunk<'_, 'chunk>,
    on_source: crate::helpers::OnSource<'_>,
    on_name: crate::helpers::OnName<'_>,
  ) -> crate::helpers::GeneratedInfo;
}

/// [StreamChunks] abstraction, see [webpack-sources source.streamChunks](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/streamChunks.js#L13).
pub trait StreamChunks {
  /// [StreamChunks] abstraction
  fn stream_chunks<'a>(&'a self) -> Box<dyn Chunks<'a> + 'a>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AsciiHit {
  Ascii,
  NotAscii,
  Unknown,
}

impl AsciiHit {
  #[inline]
  fn from_is_ascii(is_ascii: bool) -> Self {
    if is_ascii {
      Self::Ascii
    } else {
      Self::NotAscii
    }
  }

  #[inline]
  fn for_subspan(self) -> Self {
    if matches!(self, Self::Ascii) {
      Self::Ascii
    } else {
      Self::Unknown
    }
  }
}

/// A borrowed text span with ASCII metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct TextSpan<'a> {
  #[cfg_attr(allocative, allocative(skip))]
  text: &'a str,
  ascii_hit: AsciiHit,
}

impl<'a> TextSpan<'a> {
  /// Create a text span without computing its ASCII status.
  #[inline]
  pub fn new(text: &'a str) -> Self {
    Self {
      text,
      ascii_hit: AsciiHit::Unknown,
    }
  }

  /// Create a text span from an ASCII fast-path hint.
  #[inline]
  pub fn with_ascii(text: &'a str, is_ascii: bool) -> Self {
    debug_assert!(!is_ascii || text.is_ascii());
    Self {
      text,
      ascii_hit: AsciiHit::from_is_ascii(is_ascii),
    }
  }

  /// Create a text span from known ASCII status.
  #[inline]
  pub(crate) fn with_known(text: &'a str, is_ascii: bool) -> Self {
    debug_assert_eq!(is_ascii, text.is_ascii());
    Self {
      text,
      ascii_hit: AsciiHit::from_is_ascii(is_ascii),
    }
  }

  /// Return the span text.
  #[inline]
  pub fn as_str(&self) -> &'a str {
    self.text
  }

  /// Return the byte length of the span text.
  #[inline]
  pub fn len(&self) -> usize {
    self.text.len()
  }

  /// Return whether the span text is empty.
  #[inline]
  pub fn is_empty(&self) -> bool {
    self.text.is_empty()
  }

  /// Return whether the span text ends with a character.
  #[inline]
  pub fn ends_with(&self, ch: char) -> bool {
    self.text.ends_with(ch)
  }

  /// Return whether this span is ASCII.
  #[inline]
  pub fn is_ascii(&self) -> bool {
    match self.ascii_hit {
      AsciiHit::Ascii => true,
      AsciiHit::NotAscii => false,
      AsciiHit::Unknown => self.text.is_ascii(),
    }
  }

  #[inline]
  pub(crate) fn is_known_ascii(&self) -> bool {
    matches!(self.ascii_hit, AsciiHit::Ascii)
  }

  /// Return the UTF-16 length of the span.
  #[inline]
  pub fn utf16_len(&self) -> usize {
    self.utf16_len_of(self.text)
  }

  #[inline]
  pub(crate) fn subspan(&self, text: &'a str) -> Self {
    Self {
      text,
      ascii_hit: self.ascii_hit.for_subspan(),
    }
  }

  #[inline]
  pub(crate) fn utf16_len_of(&self, text: &str) -> usize {
    match self.ascii_hit {
      AsciiHit::Ascii => text.len(),
      AsciiHit::NotAscii | AsciiHit::Unknown => utf16_len(text),
    }
  }

  /// Slice this span by byte offsets.
  #[inline]
  pub fn slice(&self, start: usize, end: usize) -> Self {
    Self {
      text: &self.text[start..end],
      ascii_hit: self.ascii_hit.for_subspan(),
    }
  }

  /// Slice this span from the start to a byte offset.
  #[inline]
  pub fn slice_to(&self, end: usize) -> Self {
    Self {
      text: &self.text[..end],
      ascii_hit: self.ascii_hit.for_subspan(),
    }
  }

  /// Slice this span from a byte offset to the end.
  #[inline]
  pub fn slice_from(&self, start: usize) -> Self {
    Self {
      text: &self.text[start..],
      ascii_hit: self.ascii_hit.for_subspan(),
    }
  }
}

impl AsRef<str> for TextSpan<'_> {
  #[inline]
  fn as_ref(&self) -> &str {
    self.text
  }
}

impl std::ops::Deref for TextSpan<'_> {
  type Target = str;

  #[inline]
  fn deref(&self) -> &Self::Target {
    self.text
  }
}

/// [OnChunk] abstraction, see [webpack-sources onChunk](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/streamChunks.js#L13).
pub type OnChunk<'a, 'b> = &'a mut dyn FnMut(Option<TextSpan<'b>>, Mapping);

/// [OnSource] abstraction, see [webpack-sources onSource](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/streamChunks.js#L13).
/// Metadata borrows are valid only during the callback; clone handles to retain them.
pub type OnSource<'a> = &'a mut dyn FnMut(u32, &BytesStr, Option<&BytesStr>);

/// [OnName] abstraction, see [webpack-sources onName](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/streamChunks.js#L13).
/// The name borrow is valid only during the callback; clone its handle to retain it.
pub type OnName<'a> = &'a mut dyn FnMut(u32, &BytesStr);

/// Default stream chunks behavior impl, see [webpack-sources streamChunks](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/streamChunks.js#L15-L35).
pub fn stream_chunks_default<'chunk>(
  options: &MapOptions,
  source: &'chunk str,
  source_map: Option<&SourceMap>,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  let source = TextSpan::new(source);
  if let Some(map) = source_map {
    stream_chunks_of_source_map(options, source, map, on_chunk, on_source, on_name)
  } else {
    stream_chunks_of_raw_source(source, options, on_chunk, on_source, on_name)
  }
}

/// `GeneratedSourceInfo` abstraction, see [webpack-sources GeneratedSourceInfo](https://github.com/webpack/webpack-sources/blob/9f98066311d53a153fdc7c633422a1d086528027/lib/helpers/getGeneratedSourceInfo.js)
#[derive(Debug, PartialEq, Eq)]
pub struct GeneratedInfo {
  /// Generated line
  pub generated_line: u32,
  /// Generated column
  pub generated_column: u32,
}

/// Decodes the given mappings string into an iterator of `Mapping` items.
pub fn decode_mappings<'a>(source_map: &'a SourceMap) -> impl Iterator<Item = Mapping> + 'a {
  MappingsDecoder::new(source_map.mappings())
}

/// Encodes the given iterator of `Mapping` items into a `String`.
pub fn encode_mappings(mappings: impl Iterator<Item = Mapping>) -> String {
  let mut encoder = create_encoder(true);
  mappings.for_each(|mapping| encoder.encode(&mapping));
  encoder.drain()
}

/// Compute the number of UTF-16 code units for a UTF-8 string, using SIMD.
///
/// Formula: `utf16_len = byte_length - continuation_bytes + four_byte_leaders`
#[inline]
pub fn utf16_len(s: &str) -> usize {
  simd_utf16_len::utf16_len(s)
}

/// Convert a UTF-8 byte column within a line to a source-map column.
///
/// JavaScript source maps use zero-based UTF-16 code unit columns.
#[inline]
pub fn utf8_column_to_utf16_column(line: &str, utf8_column: usize) -> Option<usize> {
  line.get(..utf8_column).map(utf16_len)
}

// Borrow propagation may flag bytes following a match, but the lowest set byte is always
// a genuine match. Only use this mask for first-match detection with little-endian input.
#[inline(always)]
fn swar_boundary_mask(word: u64) -> u64 {
  const LO: u64 = 0x0101_0101_0101_0101;
  const HI: u64 = 0x8080_8080_8080_8080;
  const NL: u64 = 0x0A0A_0A0A_0A0A_0A0A;
  // `;` (0x3B) and `{` (0x7B) differ only in bit 6 (0x40), so `(b | 0x40) == b'{'`
  // matches `{b';', b'{'}` and no other byte value.
  const BIT40: u64 = 0x4040_4040_4040_4040;
  const LBRACE: u64 = 0x7B7B_7B7B_7B7B_7B7B;
  const RBRACE: u64 = 0x7D7D_7D7D_7D7D_7D7D;

  let x0 = word ^ NL;
  let x1 = (word | BIT40) ^ LBRACE;
  let x2 = word ^ RBRACE;
  ((x0.wrapping_sub(LO) & !x0) | (x1.wrapping_sub(LO) & !x1) | (x2.wrapping_sub(LO) & !x2)) & HI
}

#[inline]
fn find_potential_token_boundary_swar(bytes: &[u8]) -> Option<usize> {
  let (chunks, remainder) = bytes.as_chunks::<8>();
  for (chunk_idx, &chunk) in chunks.iter().enumerate() {
    let mask = swar_boundary_mask(u64::from_le_bytes(chunk));
    if mask != 0 {
      return Some(chunk_idx * 8 + (mask.trailing_zeros() >> 3) as usize);
    }
  }
  if !remainder.is_empty() {
    if let Some(&tail) = bytes.last_chunk::<8>() {
      let mask = swar_boundary_mask(u64::from_le_bytes(tail));
      if mask != 0 {
        return Some(bytes.len() - 8 + (mask.trailing_zeros() >> 3) as usize);
      }
      return None;
    }
    for (offset, &b) in remainder.iter().enumerate() {
      if b == b'\n' || (b | 0x40) == b'{' || b == b'}' {
        return Some(offset);
      }
    }
  }
  None
}

#[cfg(all(
  any(target_arch = "x86", target_arch = "x86_64"),
  target_feature = "sse2"
))]
#[inline]
#[allow(unsafe_code)]
fn find_potential_token_boundary_sse2(bytes: &[u8]) -> Option<usize> {
  #[cfg(target_arch = "x86")]
  use std::arch::x86::*;
  #[cfg(target_arch = "x86_64")]
  use std::arch::x86_64::*;

  let len = bytes.len();
  if len < 16 {
    return find_potential_token_boundary_swar(bytes);
  }

  let ptr = bytes.as_ptr();
  // SAFETY: `cfg(target_feature = "sse2")` guarantees SSE2 support at compile time,
  // and every unaligned 16-byte load below stays within `0..len` (with `len >= 16`).
  unsafe {
    let nl = _mm_set1_epi8(b'\n' as i8);
    let bit40 = _mm_set1_epi8(0x40);
    let lbrace = _mm_set1_epi8(b'{' as i8);
    let rbrace = _mm_set1_epi8(b'}' as i8);

    let mut i = 0;
    while i + 16 <= len {
      let v = _mm_loadu_si128(ptr.add(i).cast::<__m128i>());
      let m0 = _mm_cmpeq_epi8(v, nl);
      let m1 = _mm_cmpeq_epi8(_mm_or_si128(v, bit40), lbrace);
      let m2 = _mm_cmpeq_epi8(v, rbrace);
      let mask = _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(m0, m1), m2)) as u32;
      if mask != 0 {
        return Some(i + mask.trailing_zeros() as usize);
      }
      i += 16;
    }

    if i < len {
      let tail_start = len - 16;
      let v = _mm_loadu_si128(ptr.add(tail_start).cast::<__m128i>());
      let m0 = _mm_cmpeq_epi8(v, nl);
      let m1 = _mm_cmpeq_epi8(_mm_or_si128(v, bit40), lbrace);
      let m2 = _mm_cmpeq_epi8(v, rbrace);
      let mask = _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(m0, m1), m2)) as u32;
      if mask != 0 {
        return Some(tail_start + mask.trailing_zeros() as usize);
      }
    }
  }
  None
}

#[inline]
fn find_potential_token_boundary(bytes: &[u8]) -> Option<usize> {
  #[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_feature = "sse2"
  ))]
  {
    find_potential_token_boundary_sse2(bytes)
  }
  #[cfg(not(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_feature = "sse2"
  )))]
  {
    find_potential_token_boundary_swar(bytes)
  }
}

#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct PotentialTokens<'a> {
  #[cfg_attr(allocative, allocative(skip))]
  text: &'a str,
}

impl<'a> Iterator for PotentialTokens<'a> {
  type Item = &'a str;

  #[inline]
  #[allow(unsafe_code)]
  fn next(&mut self) -> Option<Self::Item> {
    if self.text.is_empty() {
      return None;
    }

    let bytes = self.text.as_bytes();
    let split_idx = match find_potential_token_boundary(bytes) {
      Some(boundary) => {
        let mut split_idx = boundary + 1;
        if bytes[boundary] != b'\n' {
          while split_idx < bytes.len() {
            match bytes[split_idx] {
              b'\n' => {
                split_idx += 1;
                break;
              }
              b';' | b' ' | b'{' | b'}' | b'\r' | b'\t' => split_idx += 1,
              _ => break,
            }
          }
        }
        split_idx
      }
      None => bytes.len(),
    };

    // SAFETY: `split_idx` is either `bytes.len()` or immediately after an ASCII delimiter
    // byte (`\n`, `;`, `{`, `}`, ` `, `\r`, `\t`), so it is always a valid UTF-8 boundary
    // within `0..=self.text.len()`.
    let text = unsafe { self.text.get_unchecked(..split_idx) };
    self.text = unsafe { self.text.get_unchecked(split_idx..) };

    Some(text)
  }
}

// /[^\n;{}]+[;{} \r\t]*\n?|[;{} \r\t]+\n?|\n/g
pub fn split_into_potential_tokens<'a>(text: &'a str) -> PotentialTokens<'a> {
  PotentialTokens { text }
}

/// Split the string with a needle, each string will contain the needle.
///
/// Copied and modified from https://github.com/rust-lang/cargo/blob/30efe860c0e4adc1a6d7057ad223dc6e47d34edf/src/cargo/sources/registry/index.rs#L1048-L1072
fn split(haystack: &str, needle: u8) -> impl Iterator<Item = &str> {
  #[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
  struct Split<'a> {
    #[cfg_attr(allocative, allocative(skip))]
    haystack: &'a str,
    needle: u8,
  }

  impl<'a> Iterator for Split<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
      if self.haystack.is_empty() {
        return None;
      }
      let (ret, remaining) = match memchr::memchr(self.needle, self.haystack.as_bytes()) {
        Some(pos) => (&self.haystack[..=pos], &self.haystack[pos + 1..]),
        None => (self.haystack, ""),
      };
      self.haystack = remaining;
      Some(ret)
    }
  }

  Split { haystack, needle }
}

// /[^\n]+\n?|\n/g
pub fn split_into_lines(source: &str) -> impl Iterator<Item = &str> {
  split(source, b'\n')
}

pub(crate) fn get_generated_source_info(source: TextSpan<'_>) -> GeneratedInfo {
  let (generated_line, generated_column) = if source.ends_with('\n') {
    (split_into_lines(source.as_str()).count() + 1, 0)
  } else {
    let mut line_count = 0;
    let mut last_line = "";

    for line in split_into_lines(source.as_str()) {
      line_count += 1;
      last_line = line;
    }

    (line_count.max(1), source.utf16_len_of(last_line))
  };
  GeneratedInfo {
    generated_line: generated_line as u32,
    generated_column: generated_column as u32,
  }
}

pub fn stream_chunks_of_raw_source<'chunk>(
  source: TextSpan<'chunk>,
  options: &MapOptions,
  on_chunk: OnChunk<'_, 'chunk>,
  _on_source: OnSource<'_>,
  _on_name: OnName<'_>,
) -> GeneratedInfo {
  if options.final_source {
    return get_generated_source_info(source);
  }

  let mut line = 1;
  let mut last_line = None;
  for l in split_into_lines(source.as_str()) {
    on_chunk(
      Some(source.subspan(l)),
      Mapping {
        generated_line: line,
        generated_column: 0,
        original: None,
      },
    );
    line += 1;
    last_line = Some(l);
  }
  if let Some(last_line) = last_line.filter(|last_line| !last_line.ends_with('\n')) {
    GeneratedInfo {
      generated_line: line - 1,
      generated_column: source.utf16_len_of(last_line) as u32,
    }
  } else {
    GeneratedInfo {
      generated_line: line,
      generated_column: 0,
    }
  }
}

/// Stream unmapped borrowed fragments without constructing a contiguous source.
pub(crate) struct RawRopeChunks<'a>(pub(crate) &'a dyn crate::Source);

impl<'source> Chunks<'source> for RawRopeChunks<'source> {
  fn stream<'chunk>(
    &'chunk self,
    options: &MapOptions,
    on_chunk: OnChunk<'_, 'chunk>,
    _on_source: OnSource<'_>,
    _on_name: OnName<'_>,
  ) -> GeneratedInfo {
    stream_chunks_of_raw_rope(self.0, options, on_chunk)
  }
}

pub(crate) fn stream_chunks_of_raw_rope<'a>(
  source: &'a dyn crate::Source,
  options: &MapOptions,
  on_chunk: OnChunk<'_, 'a>,
) -> GeneratedInfo {
  let mut line = 1;
  let mut column = 0;
  source.rope(&mut |chunk| {
    for text in split_into_lines(chunk) {
      if !options.final_source {
        on_chunk(
          Some(TextSpan::new(text)),
          Mapping {
            generated_line: line,
            generated_column: column,
            original: None,
          },
        );
      }
      if text.ends_with('\n') {
        line += 1;
        column = 0;
      } else {
        column += utf16_len(text) as u32;
      }
    }
  });
  GeneratedInfo {
    generated_line: line,
    generated_column: column,
  }
}

pub fn stream_chunks_of_source_map<'chunk>(
  options: &MapOptions,
  source: TextSpan<'chunk>,
  source_map: &SourceMap,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  match options {
    MapOptions {
      columns: true,
      final_source: true,
      ..
    } => stream_chunks_of_source_map_final(source, source_map, on_chunk, on_source, on_name),
    MapOptions {
      columns: true,
      final_source: false,
      ..
    } => stream_chunks_of_source_map_full(source, source_map, on_chunk, on_source, on_name),
    MapOptions {
      columns: false,
      final_source: true,
      ..
    } => stream_chunks_of_source_map_lines_final(source, source_map, on_chunk, on_source, on_name),
    MapOptions {
      columns: false,
      final_source: false,
      ..
    } => stream_chunks_of_source_map_lines_full(source, source_map, on_chunk, on_source, on_name),
  }
}

fn get_source<'a>(source_map: &SourceMap, source: &'a BytesStr) -> Cow<'a, BytesStr> {
  match source_map.source_root() {
    Some("") | None => Cow::Borrowed(source),
    Some(_) if is_absolute_source(source) => Cow::Borrowed(source),
    Some(root) if root.ends_with('/') => Cow::Owned(format!("{root}{source}").into()),
    Some(root) => Cow::Owned(format!("{root}/{source}").into()),
  }
}

fn is_absolute_source(source: &str) -> bool {
  source.starts_with('/') || has_uri_scheme(source)
}

fn has_uri_scheme(source: &str) -> bool {
  let Some((scheme, _)) = source.split_once(':') else {
    return false;
  };
  let mut chars = scheme.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  first.is_ascii_alphabetic()
    && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn stream_chunks_of_source_map_final<'chunk, 'source>(
  source: TextSpan<'chunk>,
  source_map: &'source SourceMap,
  on_chunk: OnChunk,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  let result = get_generated_source_info(source);
  if result.generated_line == 1 && result.generated_column == 0 {
    return result;
  }
  for (i, source) in source_map.sources().iter().enumerate() {
    on_source(
      i as u32,
      get_source(source_map, source).as_ref(),
      source_map.get_source_content(i),
    )
  }
  for (i, name) in source_map.names().iter().enumerate() {
    on_name(i as u32, name);
  }
  let name_count = source_map.names().len();
  let mut mapping_active_line = 0;
  // Branch outside the decode loop so maps without names keep the hot loop free of name checks.
  if name_count == 0 {
    source_map.decoded_mappings().for_each(|mut mapping| {
      if mapping.generated_line >= result.generated_line
        && (mapping.generated_column >= result.generated_column
          || mapping.generated_line > result.generated_line)
      {
        return;
      }
      if let Some(mut original) = mapping.original {
        original.name_index = None;
        on_chunk(
          None,
          Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            original: Some(original),
          },
        );
        mapping_active_line = mapping.generated_line;
      } else if mapping_active_line == mapping.generated_line {
        mapping.original = None;
        on_chunk(None, mapping);
      }
    });
  } else {
    source_map.decoded_mappings().for_each(|mut mapping| {
      if mapping.generated_line >= result.generated_line
        && (mapping.generated_column >= result.generated_column
          || mapping.generated_line > result.generated_line)
      {
        return;
      }
      if let Some(mut original) = mapping.original {
        if let Some(idx) = original.name_index
          && idx as usize >= name_count
        {
          original.name_index = None;
        }
        on_chunk(
          None,
          Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            original: Some(original),
          },
        );
        mapping_active_line = mapping.generated_line;
      } else if mapping_active_line == mapping.generated_line {
        mapping.original = None;
        on_chunk(None, mapping);
      }
    });
  }
  result
}

fn stream_chunks_of_source_map_full<'chunk>(
  source: TextSpan<'chunk>,
  source_map: &SourceMap,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  stream_chunks_of_source_map_full_inner::<true>(source, source_map, on_chunk, on_source, on_name)
}

fn stream_chunks_of_source_map_full_inner<'chunk, const CLEAR_UNKNOWN_NAMES: bool>(
  source: TextSpan<'chunk>,
  source_map: &SourceMap,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  let lines = LineIndex::with_known_ascii(source.as_str(), source.is_known_ascii());

  if lines.line_count() == 0 {
    return GeneratedInfo {
      generated_line: 1,
      generated_column: 0,
    };
  }
  for (i, source) in source_map.sources().iter().enumerate() {
    on_source(
      i as u32,
      get_source(source_map, source).as_ref(),
      source_map.get_source_content(i),
    )
  }
  for (i, name) in source_map.names().iter().enumerate() {
    on_name(i as u32, name);
  }
  // SAFETY: Empty sources returned above, so the last line exists.
  let last_line = unsafe { lines.get_unchecked(lines.line_count() - 1) }.line;
  let last_new_line = last_line.ends_with('\n');
  let final_line: u32 = if last_new_line {
    lines.line_count() + 1
  } else {
    lines.line_count()
  } as u32;
  let final_column: u32 = if last_new_line {
    0
  } else {
    source.utf16_len_of(last_line)
  } as u32;
  let mut current_generated_line: u32 = 1;
  let mut current_generated_index_line = lines.get(0);
  let mut current_generated_column: u32 = 0;
  let mut mapping_active = false;
  let mut active_mapping_original: Option<OriginalLocation> = None;

  let mut on_mapping = |mapping: Mapping| {
    if mapping_active && let Some(line) = current_generated_index_line {
      let chunk: &str;
      let mapping_line = current_generated_line;
      let mapping_column = current_generated_column;
      if mapping.generated_line != current_generated_line {
        chunk = line.substring(current_generated_column as usize, usize::MAX);
        current_generated_line += 1;
        current_generated_index_line = lines.get((current_generated_line - 1) as usize);
        current_generated_column = 0;
      } else {
        chunk = line.substring(
          current_generated_column as usize,
          mapping.generated_column as usize,
        );
        current_generated_column = mapping.generated_column;
      }
      if !chunk.is_empty() {
        on_chunk(
          Some(source.subspan(chunk)),
          Mapping {
            generated_line: mapping_line,
            generated_column: mapping_column,
            original: active_mapping_original,
          },
        )
      }
      mapping_active = false;
    }
    if mapping.generated_line > current_generated_line && current_generated_column > 0 {
      if let Some(line) = current_generated_index_line {
        let chunk = line.substring(current_generated_column as usize, usize::MAX);
        // The previous mapping can sit at or past the end of the line.
        if !chunk.is_empty() {
          on_chunk(
            Some(source.subspan(chunk)),
            Mapping {
              generated_line: current_generated_line,
              generated_column: current_generated_column,
              original: None,
            },
          );
        }
      }
      current_generated_line += 1;
      current_generated_index_line = lines.get((current_generated_line - 1) as usize);
      current_generated_column = 0;
    }
    while mapping.generated_line > current_generated_line {
      if let Some(line) = current_generated_index_line {
        let chunk = line.line;
        on_chunk(
          Some(source.subspan(chunk)),
          Mapping {
            generated_line: current_generated_line,
            generated_column: 0,
            original: None,
          },
        );
      }
      current_generated_line += 1;
      current_generated_index_line = lines.get((current_generated_line - 1) as usize);
    }
    if mapping.generated_column > current_generated_column {
      if let Some(line) = current_generated_index_line {
        let chunk = line.substring(
          current_generated_column as usize,
          mapping.generated_column as usize,
        );
        if !chunk.is_empty() {
          on_chunk(
            Some(source.subspan(chunk)),
            Mapping {
              generated_line: current_generated_line,
              generated_column: current_generated_column,
              original: None,
            },
          )
        }
      }
      current_generated_column = mapping.generated_column;
    }
    if let Some(original) = mapping.original.filter(|_| {
      mapping.generated_line < final_line
        || (mapping.generated_line == final_line && mapping.generated_column < final_column)
    }) {
      mapping_active = true;
      active_mapping_original = Some(original);
    }
  };

  let name_count = source_map.names().len();
  if !CLEAR_UNKNOWN_NAMES {
    source_map.decoded_mappings().for_each(&mut on_mapping);
  } else if name_count == 0 {
    source_map.decoded_mappings().for_each(|mut mapping| {
      if let Some(original) = &mut mapping.original {
        original.name_index = None;
      }
      on_mapping(mapping);
    });
  } else {
    source_map.decoded_mappings().for_each(|mut mapping| {
      if let Some(original) = &mut mapping.original
        && let Some(idx) = original.name_index
        && idx as usize >= name_count
      {
        original.name_index = None;
      }
      on_mapping(mapping);
    });
  }
  on_mapping(Mapping {
    generated_line: final_line,
    generated_column: final_column,
    original: None,
  });
  GeneratedInfo {
    generated_line: final_line,
    generated_column: final_column,
  }
}

fn stream_chunks_of_source_map_lines_final<'chunk, 'source>(
  source: TextSpan<'chunk>,
  source_map: &'source SourceMap,
  on_chunk: OnChunk,
  on_source: OnSource<'_>,
  _on_name: OnName,
) -> GeneratedInfo {
  let result = get_generated_source_info(source);
  if result.generated_line == 1 && result.generated_column == 0 {
    return GeneratedInfo {
      generated_line: 1,
      generated_column: 0,
    };
  }
  for (i, source) in source_map.sources().iter().enumerate() {
    on_source(
      i as u32,
      get_source(source_map, source).as_ref(),
      source_map.get_source_content(i),
    )
  }
  let final_line = if result.generated_column == 0 {
    result.generated_line - 1
  } else {
    result.generated_line
  };
  let mut current_generated_line = 1;

  let on_mapping = |mut mapping: Mapping| {
    if let Some(original) = mapping.original.as_mut().filter(|_| {
      current_generated_line <= mapping.generated_line && mapping.generated_line <= final_line
    }) {
      mapping.generated_column = 0;
      original.name_index = None;
      current_generated_line = mapping.generated_line + 1;
      on_chunk(None, mapping);
    }
  };
  source_map.decoded_mappings().for_each(on_mapping);
  result
}

fn stream_chunks_of_source_map_lines_full<'chunk>(
  source: TextSpan<'chunk>,
  source_map: &SourceMap,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  _on_name: OnName,
) -> GeneratedInfo {
  let lines: Vec<&str> = split_into_lines(source.as_str()).collect();
  if lines.is_empty() {
    return GeneratedInfo {
      generated_line: 1,
      generated_column: 0,
    };
  }
  for (i, source) in source_map.sources().iter().enumerate() {
    on_source(
      i as u32,
      get_source(source_map, source).as_ref(),
      source_map.get_source_content(i),
    )
  }
  let mut current_generated_line = 1;
  let on_mapping = |mut mapping: Mapping| {
    if mapping.original.is_none()
      || mapping.generated_line < current_generated_line
      || mapping.generated_line as usize > lines.len()
    {
      return;
    }
    while mapping.generated_line > current_generated_line {
      if current_generated_line as usize <= lines.len() {
        let chunk = &lines[current_generated_line as usize - 1];
        on_chunk(
          Some(source.subspan(chunk)),
          Mapping {
            generated_line: current_generated_line,
            generated_column: 0,
            original: None,
          },
        );
      }
      current_generated_line += 1;
    }
    if let Some(original) = mapping
      .original
      .as_mut()
      .filter(|_| mapping.generated_line as usize <= lines.len())
    {
      let chunk = &lines[current_generated_line as usize - 1];
      mapping.generated_column = 0;
      original.name_index = None;
      on_chunk(Some(source.subspan(chunk)), mapping);
      current_generated_line += 1;
    }
  };
  source_map.decoded_mappings().for_each(on_mapping);
  while current_generated_line as usize <= lines.len() {
    let chunk = &lines[current_generated_line as usize - 1];
    on_chunk(
      Some(source.subspan(chunk)),
      Mapping {
        generated_line: current_generated_line,
        generated_column: 0,
        original: None,
      },
    );
    current_generated_line += 1;
  }
  let last_line = &lines[lines.len() - 1];
  let last_new_line = last_line.ends_with('\n');
  let final_line = if last_new_line {
    lines.len() + 1
  } else {
    lines.len()
  } as u32;
  let final_column = if last_new_line {
    0
  } else {
    source.utf16_len_of(last_line)
  } as u32;
  GeneratedInfo {
    generated_line: final_line,
    generated_column: final_column,
  }
}

struct SourceMapLine<'row, 'text> {
  mappings: &'row [Mapping],
  chunks: &'row [&'text str],
  columns_are_sorted: bool,
}

#[derive(Default)]
struct InnerSourceMapIndex<'a> {
  line_mapping_offsets: Vec<usize>,
  mappings: Vec<Mapping>,
  chunks: Vec<&'a str>,
  columns_are_sorted: Vec<bool>,
}

impl<'a> InnerSourceMapIndex<'a> {
  fn push(&mut self, chunk: &'a str, mapping: Mapping) {
    let line = mapping.generated_line as usize;
    if line > self.line_mapping_offsets.len() {
      self.line_mapping_offsets.resize(line, self.mappings.len());
      self.columns_are_sorted.resize(line, true);
    } else {
      debug_assert_eq!(line, self.line_mapping_offsets.len());
      self.columns_are_sorted[line - 1] &= self
        .mappings
        .last()
        .is_none_or(|previous| previous.generated_column <= mapping.generated_column);
    }
    self.mappings.push(mapping);
    self.chunks.push(chunk);
  }

  fn finish_build(&mut self) {
    self.line_mapping_offsets.push(self.mappings.len());
  }

  fn get_line(&self, line_index: usize) -> Option<SourceMapLine<'_, 'a>> {
    let &[start, end] = self.line_mapping_offsets.get(line_index..)?.first_chunk()?;
    Some(SourceMapLine {
      mappings: &self.mappings[start..end],
      chunks: &self.chunks[start..end],
      columns_are_sorted: self.columns_are_sorted[line_index],
    })
  }
}

#[allow(clippy::too_many_arguments)]
pub fn stream_chunks_of_combined_source_map<'chunk, 'source>(
  options: &MapOptions,
  source: &'chunk str,
  source_map: &'source SourceMap,
  inner_source_name: &'source BytesStr,
  inner_source: Option<&'source BytesStr>,
  inner_source_map: &'source SourceMap,
  remove_inner_source: bool,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> GeneratedInfo {
  let on_source = RefCell::new(on_source);
  let inner_source: RefCell<Option<&BytesStr>> = RefCell::new(inner_source);
  let outer_names = source_map.names();
  let inner_names = inner_source_map.names();
  let inner_sources_content = inner_source_map.sources_content();
  let source_mapping: RefCell<HashMap<BytesStr, u32>> = RefCell::new(HashMap::default());
  let mut name_mapping: HashMap<&str, u32> = HashMap::default();
  let mut intern_name = |name: &'source BytesStr| {
    let next_id = name_mapping.len() as u32;
    i64::from(*name_mapping.entry(name.as_str()).or_insert_with(|| {
      on_name(next_id, name);
      next_id
    }))
  };
  let source_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let name_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let outer_source_index: RefCell<i64> = RefCell::new(-2);
  let inner_source_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let inner_source_index_value_mapping: RefCell<LinearMap<BytesStr>> =
    RefCell::new(LinearMap::default());
  let inner_source_content_lines: RefCell<LinearMap<OnceCell<Option<SourceContentLines>>>> =
    RefCell::new(LinearMap::default());
  let inner_name_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let inner_lines = RefCell::new(InnerSourceMapIndex::default());

  let mut cursor_line = 0;
  let mut cursor_next = 0;
  let mut cursor_column = 0;
  let mut find_inner_mapping =
    |line_data: &SourceMapLine<'_, '_>, line: i64, column: i64| -> Option<usize> {
      let mappings = line_data.mappings;
      let column = column as u32;
      let mut next = 0;
      let mut end = mappings.len();
      // Resume after the last hit only when it is still at or before this query.
      // Keep the scan bounded so far jumps can still use binary search.
      if line == cursor_line && column >= cursor_column && line_data.columns_are_sorted {
        next = cursor_next;
        let stop = (next + 8).min(end);
        while next < stop && mappings[next].generated_column <= column {
          next += 1;
        }
        if next < stop {
          end = next;
        }
      }
      while next < end {
        let middle = (next + end) >> 1;
        if mappings[middle].generated_column <= column {
          next = middle + 1;
        } else {
          end = middle;
        }
      }
      let hit = next.checked_sub(1)?;
      cursor_line = line;
      cursor_next = next;
      cursor_column = mappings[hit].generated_column;
      Some(hit)
    };

  stream_chunks_of_source_map(
    options,
    TextSpan::new(source),
    source_map,
    &mut |chunk, mapping| {
      let source_index = mapping
        .original
        .as_ref()
        .map_or(-1, |o| o.source_index as i64);
      let original_line = mapping
        .original
        .as_ref()
        .map_or(-1, |o| o.original_line as i64);
      let original_column = mapping
        .original
        .as_ref()
        .map_or(-1, |o| o.original_column as i64);
      let name_index = mapping
        .original
        .as_ref()
        .and_then(|o| o.name_index)
        .map(|i| i as i64)
        .unwrap_or(-1);

      // Check if this is a mapping to the inner source
      if source_index == *outer_source_index.borrow() {
        let source_index = source_index as u32;

        // Check if there is a mapping in the inner source
        let inner_lines = inner_lines.borrow();
        if let Some(line_data) = (original_line as usize)
          .checked_sub(1)
          .and_then(|line_index| inner_lines.get_line(line_index))
          && let Some(idx) = find_inner_mapping(&line_data, original_line, original_column)
        {
          let inner_mapping = line_data.mappings[idx];
          if let Some(original) = inner_mapping.original {
            let inner_source_index = original.source_index;
            let inner_original_line = i64::from(original.original_line);
            let mut inner_original_column = i64::from(original.original_column);
            let mut inner_name_index = original.name_index.map_or(-1, i64::from);
            // Check for an identity mapping
            // where we are allowed to adjust the original column
            let location_in_chunk = original_column - i64::from(inner_mapping.generated_column);
            let content_lines = (location_in_chunk > 0
              || (inner_name_index < 0 && name_index >= 0))
              .then(|| inner_source_content_lines.borrow());
            let original_source_line = content_lines.as_ref().and_then(|lines| {
              lines
                .get(&inner_source_index)?
                .get_or_init(|| {
                  inner_sources_content
                    .get(inner_source_index as usize)
                    .and_then(Option::as_ref)
                    .cloned()
                    .map(SourceContentLines::new)
                })
                .as_ref()
                .map(|lines| lines.get(inner_original_line as usize - 1))
            });
            if location_in_chunk > 0
              && let Some(Some(original_line)) = original_source_line
            {
              let start = inner_original_column as usize;
              if let Some(end) = start.checked_add(location_in_chunk as usize)
                && let Some(original_chunk) = original_line.checked_substring(start, end)
                && line_data.chunks[idx].starts_with(original_chunk)
              {
                inner_original_column += location_in_chunk;
                inner_name_index = -1;
              }
            }

            // We have a inner mapping to original source

            // emit source when needed and compute global source index
            let mut inner_source_index_mapping = inner_source_index_mapping.borrow_mut();
            let mut source_index = inner_source_index_mapping
              .get(&inner_source_index)
              .copied()
              .unwrap_or(-2);
            if source_index == -2 {
              let inner_source_index_value_mapping = inner_source_index_value_mapping.borrow();
              let empty_source = BytesStr::new();
              let source_name = inner_source_index_value_mapping.get(&inner_source_index);
              let source = source_name.unwrap_or(&empty_source);
              let mut source_mapping = source_mapping.borrow_mut();
              let mut global_index = source_mapping.get(source).copied();
              if global_index.is_none() {
                let len = source_mapping.len() as u32;
                source_mapping.insert(source.clone(), len);
                let source_content = source_name
                  .and_then(|_| inner_sources_content.get(inner_source_index as usize))
                  .and_then(Option::as_ref);
                on_source.borrow_mut()(len, source, source_content);
                global_index = Some(len);
              }
              source_index = global_index.unwrap() as i64;
              inner_source_index_mapping.insert(inner_source_index, source_index);
            }

            // emit name when needed and compute global name index
            let mut final_name_index = -1;
            if inner_name_index >= 0 {
              let inner_name_index = inner_name_index as u32;
              // when we have a inner name
              let mut inner_name_index_mapping = inner_name_index_mapping.borrow_mut();
              final_name_index = inner_name_index_mapping
                .get(&inner_name_index)
                .copied()
                .unwrap_or(-2);
              if final_name_index == -2 {
                if let Some(name) = inner_names.get(inner_name_index as usize) {
                  final_name_index = intern_name(name);
                } else {
                  final_name_index = -1;
                }
                inner_name_index_mapping.insert(inner_name_index, final_name_index);
              }
            } else if name_index >= 0
              && let Some(original_source_line) = original_source_line
            {
              let name_index = name_index as u32;
              // An outer name can be used when it matches the original code.
              let name = &outer_names[name_index as usize];
              let original_name = original_source_line.map_or("", |line| {
                let start = inner_original_column as usize;
                line.substring(start, start + utf16_len(name))
              });
              if name.as_str() == original_name {
                let mut name_index_mapping = name_index_mapping.borrow_mut();
                final_name_index = name_index_mapping.get(&name_index).copied().unwrap_or(-2);
                if final_name_index == -2 {
                  final_name_index = intern_name(name);
                  name_index_mapping.insert(name_index, final_name_index);
                }
              }
            }
            on_chunk(
              chunk,
              Mapping {
                generated_line: mapping.generated_line,
                generated_column: mapping.generated_column,
                original: (source_index >= 0).then_some(OriginalLocation {
                  source_index: source_index as u32,
                  original_line: inner_original_line as u32,
                  original_column: inner_original_column as u32,
                  name_index: (final_name_index >= 0).then_some(final_name_index as u32),
                }),
              },
            );
            return;
          }
        }

        // We have a mapping to the inner source, but no inner mapping
        if remove_inner_source {
          on_chunk(
            chunk,
            Mapping {
              generated_line: mapping.generated_line,
              generated_column: mapping.generated_column,
              original: None,
            },
          );
          return;
        } else {
          let mut source_index_mapping = source_index_mapping.borrow_mut();
          if source_index_mapping.get(&source_index) == Some(&-2) {
            let mut source_mapping = source_mapping.borrow_mut();
            let mut global_index = source_mapping.get(inner_source_name).copied();
            if global_index.is_none() {
              let len = source_mapping.len() as u32;
              source_mapping.insert(inner_source_name.clone(), len);
              on_source.borrow_mut()(len, inner_source_name, *inner_source.borrow());
              global_index = Some(len);
            }
            source_index_mapping.insert(source_index, global_index.unwrap() as i64);
          }
        }
      }

      let final_source_index = if source_index < 0 {
        -1
      } else {
        let source_index = source_index as u32;
        source_index_mapping
          .borrow()
          .get(&source_index)
          .copied()
          .unwrap_or(-1)
      };
      if final_source_index < 0 {
        // no source, so we make it a generated chunk
        on_chunk(
          chunk,
          Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            original: None,
          },
        );
      } else {
        // Pass through the chunk with mapping
        let mut name_index_mapping = name_index_mapping.borrow_mut();
        let mut final_name_index = if name_index >= 0 {
          let name_index = name_index as u32;
          name_index_mapping.get(&name_index).copied().unwrap_or(-1)
        } else {
          -1
        };
        if final_name_index == -2 {
          let name_index = name_index as u32;
          let name = &outer_names[name_index as usize];
          final_name_index = intern_name(name);
          name_index_mapping.insert(name_index, final_name_index);
        }
        on_chunk(
          chunk,
          Mapping {
            generated_line: mapping.generated_line,
            generated_column: mapping.generated_column,
            original: (final_source_index >= 0).then_some(OriginalLocation {
              source_index: final_source_index as u32,
              original_line: original_line as u32,
              original_column: original_column as u32,
              name_index: (final_name_index >= 0).then_some(final_name_index as u32),
            }),
          },
        );
      }
    },
    &mut |i, source, source_content| {
      if source == inner_source_name {
        *outer_source_index.borrow_mut() = i as i64;
        let mut inner_source = inner_source.borrow_mut();
        if inner_source.is_none() {
          *inner_source = source_map.get_source_content(i as usize);
        }
        source_index_mapping.borrow_mut().insert(i, -2);
        // Without intermediate text we cannot stream the inner map. Leave its
        // mappings empty so the outer mapping follows the existing fallback,
        // retaining missing content or dropping it when remove_inner_source is set.
        let Some(source_content) = *inner_source else {
          return;
        };
        let mut inner_lines = inner_lines.borrow_mut();
        // Matching outer sources share the same intermediate text and inner map.
        // A completed index always has a trailing offset, even for an empty stream.
        if !inner_lines.line_mapping_offsets.is_empty() {
          return;
        }
        let inner_text = TextSpan::new(source_content.as_str());
        let mut on_inner_chunk = |chunk: Option<TextSpan<'source>>, mapping: Mapping| {
          // Non-final streams emit the actual text slice for each mapping.
          inner_lines.push(chunk.unwrap().as_str(), mapping);
        };
        let mut on_inner_source = |i: u32, source: &BytesStr, _: Option<&BytesStr>| {
          inner_source_content_lines
            .borrow_mut()
            .insert(i, Default::default());
          inner_source_index_mapping.borrow_mut().insert(i, -2);
          inner_source_index_value_mapping
            .borrow_mut()
            .insert(i, source.clone());
        };
        let mut on_inner_name = |i: u32, _: &BytesStr| {
          inner_name_index_mapping.borrow_mut().insert(i, -2);
        };
        if options.columns {
          // Keep unknown name indices: an inner mapping with a missing name must still
          // prevent falling back to the outer name.
          stream_chunks_of_source_map_full_inner::<false>(
            inner_text,
            inner_source_map,
            &mut on_inner_chunk,
            &mut on_inner_source,
            &mut on_inner_name,
          );
        } else {
          stream_chunks_of_source_map(
            &MapOptions {
              columns: false,
              final_source: false,
            },
            inner_text,
            inner_source_map,
            &mut on_inner_chunk,
            &mut on_inner_source,
            &mut on_inner_name,
          );
        }
        inner_lines.finish_build();
      } else {
        let mut source_mapping = source_mapping.borrow_mut();
        let mut global_index = source_mapping.get(source).copied();
        if global_index.is_none() {
          let len = source_mapping.len() as u32;
          source_mapping.insert(source.clone(), len);
          on_source.borrow_mut()(len, source, source_content);
          global_index = Some(len);
        }
        source_index_mapping
          .borrow_mut()
          .insert(i, global_index.unwrap() as i64);
      }
    },
    &mut |i, _| {
      name_index_mapping.borrow_mut().insert(i, -2);
    },
  )
}

pub fn stream_and_get_source_and_map<'source, 'chunk>(
  options: &MapOptions,
  chunks: &'chunk dyn Chunks<'source>,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> (GeneratedInfo, Option<SourceMap>, Option<LineMappingEnd>) {
  let mut mappings_encoder = create_encoder(options.columns);
  let mut sources: Vec<BytesStr> = Vec::new();
  let mut sources_content: Vec<Option<BytesStr>> = Vec::new();
  let mut names: Vec<BytesStr> = Vec::new();

  let generated_info = chunks.stream(
    options,
    &mut |chunk, mut mapping| {
      if !options.columns
        && let Some(original) = &mut mapping.original
      {
        original.name_index = None;
      }
      mappings_encoder.encode(&mapping);
      on_chunk(chunk, mapping);
    },
    &mut |source_index, source, source_content| {
      let source_index2 = source_index as usize;
      while sources.len() <= source_index2 {
        sources.push(BytesStr::new());
      }
      sources[source_index2] = source.clone();
      if let Some(source_content) = source_content {
        while sources_content.len() <= source_index2 {
          sources_content.push(None);
        }
        sources_content[source_index2] = Some(source_content.clone());
      }
      on_source(source_index, source, source_content);
    },
    &mut |name_index, name| {
      if !options.columns {
        return;
      }
      let name_index2 = name_index as usize;
      while names.len() <= name_index2 {
        names.push(BytesStr::new());
      }
      names[name_index2] = name.clone();
      on_name(name_index, name);
    },
  );

  if !sources_content.is_empty() {
    sources_content.resize(sources.len(), None);
  }
  let mappings = mappings_encoder.drain();
  let map = if mappings.is_empty() {
    None
  } else {
    Some(SourceMap {
      version: 3,
      file: None,
      mappings: mappings.into(),
      sources: shared_slice(sources.into_iter()),
      sources_content: shared_slice(sources_content.into_iter()),
      names: shared_slice(names.into_iter()),
      source_root: None,
      debug_id: None,
      ignore_list: None,
    })
  };
  let mapping_end = match (&mappings_encoder, &map) {
    (MappingsEncoder::LinesOnly(encoder), Some(map)) => encoder.mapping_end(map.sources().len()),
    _ => None,
  };
  (generated_info, map, mapping_end)
}

#[cfg(test)]
mod tests {
  use std::sync::LazyLock;

  use super::{
    GeneratedInfo, TextSpan, split_into_potential_tokens, stream_chunks_of_source_map_final,
    stream_chunks_of_source_map_full, stream_chunks_of_source_map_lines_final,
    stream_chunks_of_source_map_lines_full,
  };
  use crate::{Mapping, OriginalLocation, SourceMap};

  const UTF16_SOURCE: &str = "var i18n = JSON.parse('{\"魑魅魍魉\":{\"en-US\":\"Evil spirits\",\"zh-CN\":\"魑魅魍魉\"}}');\nvar __webpack_exports___ = i18n[\"魑魅魍魉\"];\nexport { __webpack_exports___ as 魑魅魍魉 };";

  static UTF16_SOURCE_MAP: LazyLock<SourceMap> = LazyLock::new(|| {
    SourceMap::from_json("{\"version\":3,\"sources\":[\"i18.js\"],\"sourcesContent\":[\"var i18n = JSON.parse('{\\\"魑魅魍魉\\\":{\\\"en-US\\\":\\\"Evil spirits\\\",\\\"zh-CN\\\":\\\"魑魅魍魉\\\"}}');\\nvar __webpack_exports___ = i18n[\\\"魑魅魍魉\\\"];\\nexport { __webpack_exports___ as 魑魅魍魉 };\\n\"],\"names\":[\"i18n\",\"JSON\",\"__webpack_exports___\",\"魑魅魍魉\"],\"mappings\":\"AAAA,IAAIA,OAAOC,KAAK,KAAK,CAAC;AACtB,IAAIC,uBAAuBF,IAAI,CAAC,OAAO;AACvC,SAASE,wBAAwBC,IAAI,GAAG\"}".to_string()).unwrap()
  });

  #[test]
  fn should_convert_between_utf8_and_utf16_columns() {
    let line = "中😀a";

    assert_eq!(super::utf8_column_to_utf16_column(line, 0), Some(0));
    assert_eq!(super::utf8_column_to_utf16_column(line, 3), Some(1));
    assert_eq!(super::utf8_column_to_utf16_column(line, 7), Some(3));
    assert_eq!(super::utf8_column_to_utf16_column(line, 8), Some(4));
    assert_eq!(super::utf8_column_to_utf16_column(line, 4), None);
  }

  #[test]
  fn test_stream_chunks_of_source_map_full_handles_multi_unit_utf16() {
    let source = UTF16_SOURCE;
    let source_map = &*UTF16_SOURCE_MAP;

    let mut chunks = vec![];

    let generated_info = stream_chunks_of_source_map_full(
      TextSpan::new(source),
      source_map,
      &mut |chunk, mapping| {
        chunks.push((chunk.unwrap().as_str(), mapping));
      },
      &mut |_i, _source, _source_content| {},
      &mut |_i, _name| {},
    );

    assert_eq!(
      chunks,
      vec![
        (
          "var ",
          Mapping {
            generated_line: 1,
            generated_column: 0,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 0,
              name_index: None
            })
          }
        ),
        (
          "i18n = ",
          Mapping {
            generated_line: 1,
            generated_column: 4,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 4,
              name_index: Some(0)
            })
          }
        ),
        (
          "JSON.",
          Mapping {
            generated_line: 1,
            generated_column: 11,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 11,
              name_index: Some(1)
            })
          }
        ),
        (
          "parse",
          Mapping {
            generated_line: 1,
            generated_column: 16,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 16,
              name_index: None
            })
          }
        ),
        (
          "(",
          Mapping {
            generated_line: 1,
            generated_column: 21,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 21,
              name_index: None
            })
          }
        ),
        (
          "'{\"魑魅魍魉\":{\"en-US\":\"Evil spirits\",\"zh-CN\":\"魑魅魍魉\"}}');\n",
          Mapping {
            generated_line: 1,
            generated_column: 22,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 1,
              original_column: 22,
              name_index: None
            })
          }
        ),
        (
          "var ",
          Mapping {
            generated_line: 2,
            generated_column: 0,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 0,
              name_index: None
            })
          }
        ),
        (
          "__webpack_exports___ = ",
          Mapping {
            generated_line: 2,
            generated_column: 4,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 4,
              name_index: Some(2)
            })
          }
        ),
        (
          "i18n",
          Mapping {
            generated_line: 2,
            generated_column: 27,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 27,
              name_index: Some(0)
            })
          }
        ),
        (
          "[",
          Mapping {
            generated_line: 2,
            generated_column: 31,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 31,
              name_index: None
            })
          }
        ),
        (
          "\"魑魅魍魉\"]",
          Mapping {
            generated_line: 2,
            generated_column: 32,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 32,
              name_index: None
            })
          }
        ),
        (
          ";\n",
          Mapping {
            generated_line: 2,
            generated_column: 39,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 2,
              original_column: 39,
              name_index: None
            })
          }
        ),
        (
          "export { ",
          Mapping {
            generated_line: 3,
            generated_column: 0,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 3,
              original_column: 0,
              name_index: None
            })
          }
        ),
        (
          "__webpack_exports___ as ",
          Mapping {
            generated_line: 3,
            generated_column: 9,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 3,
              original_column: 9,
              name_index: Some(2)
            })
          }
        ),
        (
          "魑魅魍魉",
          Mapping {
            generated_line: 3,
            generated_column: 33,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 3,
              original_column: 33,
              name_index: Some(3)
            })
          }
        ),
        (
          " };",
          Mapping {
            generated_line: 3,
            generated_column: 37,
            original: Some(OriginalLocation {
              source_index: 0,
              original_line: 3,
              original_column: 37,
              name_index: None
            })
          }
        )
      ]
    );

    assert_eq!(
      generated_info,
      GeneratedInfo {
        generated_line: 3,
        generated_column: 40
      }
    )
  }

  #[test]
  fn test_stream_chunks_of_source_map_final_handles_multi_unit_utf16() {
    let source = UTF16_SOURCE;
    let source_map = &*UTF16_SOURCE_MAP;

    let generated_info = stream_chunks_of_source_map_final(
      TextSpan::new(source),
      source_map,
      &mut |_chunk, _mapping| {},
      &mut |_i, _source, _source_content| {},
      &mut |_i, _name| {},
    );

    assert_eq!(
      generated_info,
      GeneratedInfo {
        generated_line: 3,
        generated_column: 40
      }
    )
  }

  #[test]
  fn test_stream_chunks_of_source_map_lines_final_handles_multi_unit_utf16() {
    let source = UTF16_SOURCE;
    let source_map = &*UTF16_SOURCE_MAP;

    let generated_info = stream_chunks_of_source_map_lines_final(
      TextSpan::new(source),
      source_map,
      &mut |_chunk, _mapping| {},
      &mut |_i, _source, _source_content| {},
      &mut |_i, _name| {},
    );

    assert_eq!(
      generated_info,
      GeneratedInfo {
        generated_line: 3,
        generated_column: 40
      }
    )
  }

  #[test]
  fn test_stream_chunks_of_source_map_lines_full_handles_multi_unit_utf16() {
    let source = UTF16_SOURCE;
    let source_map = &*UTF16_SOURCE_MAP;

    let generated_info = stream_chunks_of_source_map_lines_full(
      TextSpan::new(source),
      source_map,
      &mut |_chunk, _mapping| {},
      &mut |_i, _source, _source_content| {},
      &mut |_i, _name| {},
    );

    assert_eq!(
      generated_info,
      GeneratedInfo {
        generated_line: 3,
        generated_column: 40
      }
    )
  }

  #[test]
  fn test_split_into_potential_tokens() {
    let tokens = split_into_potential_tokens("var i18n = JSON.parse('{\"魑魅魍魉\":{\"en-US\":\"Evil spirits\",\"zh-CN\":\"魑魅魍魉\"}}');\nvar __webpack_exports___ = i18n[\"魑魅魍魉\"];\nexport { __webpack_exports___ as 魑魅魍魉 };").collect::<Vec<_>>();
    assert_eq!(
      tokens,
      vec![
        "var i18n = JSON.parse('{",
        "\"魑魅魍魉\":{",
        "\"en-US\":\"Evil spirits\",\"zh-CN\":\"魑魅魍魉\"}}",
        "');\n",
        "var __webpack_exports___ = i18n[\"魑魅魍魉\"];\n",
        "export { ",
        "__webpack_exports___ as 魑魅魍魉 };",
      ]
    );
  }

  #[test]
  fn test_split_into_potential_tokens_ascii_boundaries() {
    let tokens = split_into_potential_tokens("\nfoo();\nbar { baz }\n{};\n").collect::<Vec<_>>();
    assert_eq!(tokens, vec!["\n", "foo();\n", "bar { ", "baz }\n", "{};\n"]);
  }
}
