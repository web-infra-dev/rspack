use core::str;
use std::{
  borrow::{BorrowMut, Cow},
  cell::{OnceCell, RefCell},
};

use bytes_str::BytesStr;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  MapOptions, SourceMap,
  encoder::{MappingsEncoder, create_encoder},
  line_index::LineIndex,
  linear_map::LinearMap,
  mappings::{Mappings, MappingsBuilder, TokenLookupTable},
  source::{MapUsage, Mapping, OriginalLocation},
  source_content_lines::SourceContentLines,
};

pub fn get_map<'a>(chunks: &dyn Chunks<'a>, options: &MapOptions) -> Option<SourceMap> {
  let mut mappings = MapMappingsBuilder::new(options);
  let mut sources: Vec<BytesStr> = Vec::new();
  let mut sources_content: Vec<Option<BytesStr>> = Vec::new();
  let mut names: Vec<BytesStr> = Vec::new();

  chunks.stream(
    &MapOptions {
      final_source: true,
      ..*options
    },
    // on_chunk
    &mut |_, mapping| {
      mappings.push(mapping);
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
  let mappings = mappings.finish();
  (!mappings.is_empty())
    .then(|| SourceMap::with_mappings(mappings, sources, sources_content, names))
}

enum MapMappingsBuilder {
  Tokens(MappingsBuilder),
  Vlq(MappingsEncoder),
}

impl MapMappingsBuilder {
  fn new(options: &MapOptions) -> Self {
    match options.usage {
      MapUsage::Composition => Self::Tokens(MappingsBuilder::new(options.columns)),
      _ => Self::Vlq(create_encoder(options.columns)),
    }
  }

  fn push(&mut self, mapping: Mapping) {
    match self {
      Self::Tokens(builder) => builder.push(mapping),
      Self::Vlq(encoder) => encoder.encode(&mapping),
    }
  }

  fn finish(self) -> Mappings {
    match self {
      Self::Tokens(builder) => builder.finish(),
      Self::Vlq(mut encoder) => Mappings::from(BytesStr::from(encoder.drain())),
    }
  }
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
  source_map.mappings.iter()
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

#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct PotentialTokens<'a> {
  #[cfg_attr(allocative, allocative(skip))]
  text: &'a str,
  remaining_line_len: usize,
}

impl<'a> Iterator for PotentialTokens<'a> {
  type Item = &'a str;

  #[allow(unsafe_code)]
  fn next(&mut self) -> Option<Self::Item> {
    if self.text.is_empty() {
      return None;
    }

    let bytes = self.text.as_bytes();
    // Reuse the newline boundary while consuming multiple tokens from one line.
    if self.remaining_line_len == 0 {
      self.remaining_line_len =
        memchr::memchr(b'\n', bytes).map_or(bytes.len(), |newline| newline + 1);
    }
    let line = &bytes[..self.remaining_line_len];
    let split_idx = if let Some(boundary) = memchr::memchr3(b';', b'{', b'}', line) {
      let delimiters = line[boundary..]
        .iter()
        .take_while(|&&byte| matches!(byte, b';' | b' ' | b'{' | b'}' | b'\r' | b'\t' | b'\n'))
        .count();
      boundary + delimiters
    } else {
      self.remaining_line_len
    };
    // SAFETY: split_idx follows an ASCII delimiter or is the end of the input.
    let text = unsafe { self.text.get_unchecked(..split_idx) };
    self.text = unsafe { self.text.get_unchecked(split_idx..) };
    self.remaining_line_len -= split_idx;

    Some(text)
  }
}

// /[^\n;{}]+[;{} \r\t]*\n?|[;{} \r\t]+\n?|\n/g
pub fn split_into_potential_tokens<'a>(text: &'a str) -> PotentialTokens<'a> {
  PotentialTokens {
    text,
    remaining_line_len: 0,
  }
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
      generated_column: last_line.len() as u32,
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
  let mut mapping_active_line = 0;
  let mut on_mapping = |mapping: Mapping| {
    if mapping.generated_line >= result.generated_line
      && (mapping.generated_column >= result.generated_column
        || mapping.generated_line > result.generated_line)
    {
      return;
    }
    if let Some(original) = mapping.original {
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
      on_chunk(
        None,
        Mapping {
          generated_line: mapping.generated_line,
          generated_column: mapping.generated_column,
          original: None,
        },
      );
    }
  };
  source_map.decoded_mappings().for_each(&mut on_mapping);
  result
}

fn stream_chunks_of_source_map_full<'chunk>(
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
        on_chunk(
          Some(source.subspan(chunk)),
          Mapping {
            generated_line: current_generated_line,
            generated_column: current_generated_column,
            original: None,
          },
        );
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
        on_chunk(
          Some(source.subspan(chunk)),
          Mapping {
            generated_line: current_generated_line,
            generated_column: current_generated_column,
            original: None,
          },
        )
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

  source_map.decoded_mappings().for_each(&mut on_mapping);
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

  let mut on_mapping = |mut mapping: Mapping| {
    if let Some(original) = mapping.original.as_mut().filter(|_| {
      current_generated_line <= mapping.generated_line && mapping.generated_line <= final_line
    }) {
      mapping.generated_column = 0;
      original.name_index = None;
      current_generated_line = mapping.generated_line + 1;
      on_chunk(None, mapping);
    }
  };
  source_map.decoded_mappings().for_each(&mut on_mapping);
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
  let mut on_mapping = |mut mapping: Mapping| {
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
  source_map.decoded_mappings().for_each(&mut on_mapping);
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

#[derive(Debug)]
struct SourceMapLineData<'a> {
  pub mappings_data: Vec<i64>,
  pub chunks: Vec<TextSpan<'a>>,
}

type InnerSourceIndexValueMapping = LinearMap<(BytesStr, Option<BytesStr>)>;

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
  let source_mapping: RefCell<HashMap<BytesStr, u32>> = RefCell::new(HashMap::default());
  let mut name_mapping: HashMap<BytesStr, u32> = HashMap::default();
  let source_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let name_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let name_index_value_mapping: RefCell<LinearMap<BytesStr>> = RefCell::new(LinearMap::default());
  let inner_source_index: RefCell<i64> = RefCell::new(-2);
  let inner_source_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let inner_source_index_value_mapping: RefCell<InnerSourceIndexValueMapping> =
    RefCell::new(LinearMap::default());
  let inner_source_contents: RefCell<LinearMap<Option<BytesStr>>> =
    RefCell::new(LinearMap::default());
  let inner_source_content_lines: RefCell<LinearMap<OnceCell<Option<SourceContentLines>>>> =
    RefCell::new(LinearMap::default());
  let inner_name_index_mapping: RefCell<LinearMap<i64>> = RefCell::new(LinearMap::default());
  let inner_name_index_value_mapping: RefCell<LinearMap<BytesStr>> =
    RefCell::new(LinearMap::default());
  let inner_source_map_line_data: RefCell<Vec<SourceMapLineData>> = RefCell::new(Vec::new());
  let token_lookup = RefCell::new(None::<TokenLookupTable<'source>>);

  let find_inner_mapping = |line: i64, column: i64| {
    if let Some(table) = token_lookup.borrow().as_ref() {
      let (mapping, text) =
        table.lookup_token(u32::try_from(line).ok()?, u32::try_from(column).ok()?)?;
      let original = mapping.original?;
      return Some((
        mapping.generated_column as i64,
        original,
        TextSpan::new(text),
      ));
    }
    let inner_source_map_line_data = inner_source_map_line_data.borrow();
    let index = usize::try_from(line).ok()?.checked_sub(1)?;
    let data = inner_source_map_line_data.get(index)?;
    let mut l = 0;
    let mut r = data.mappings_data.len() / 5;
    while l < r {
      let m = (l + r) >> 1;
      if data.mappings_data[m * 5] <= column {
        l = m + 1;
      } else {
        r = m;
      }
    }
    let index = l.checked_sub(1)?;
    let fields = &data.mappings_data[index * 5..][..5];
    let source_index = u32::try_from(fields[1]).ok()?;
    Some((
      fields[0],
      OriginalLocation {
        source_index,
        original_line: fields[2] as u32,
        original_column: fields[3] as u32,
        name_index: u32::try_from(fields[4]).ok(),
      },
      data.chunks[index],
    ))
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
      if source_index == *inner_source_index.borrow() {
        let source_index = source_index as u32;

        // Check if there is a mapping in the inner source
        if let Some((inner_generated_column, original, inner_chunk)) =
          find_inner_mapping(original_line, original_column)
        {
          let inner_source_index = original.source_index;
          let inner_original_line = i64::from(original.original_line);
          let mut inner_original_column = i64::from(original.original_column);
          let mut inner_name_index = original.name_index.map_or(-1, i64::from);
          // Adjust the column only when the intermediate span matches the original text.
          let location_in_chunk = original_column - inner_generated_column;
          if location_in_chunk > 0 {
            let inner_source_content_lines = inner_source_content_lines.borrow_mut();
            let original_source_lines = match inner_source_content_lines.get(&inner_source_index) {
              Some(once_cell) => once_cell.get_or_init(|| {
                let inner_source_contents = inner_source_contents.borrow();
                match inner_source_contents.get(&inner_source_index) {
                  Some(Some(source_content)) => {
                    Some(SourceContentLines::new(source_content.clone()))
                  }
                  _ => None,
                }
              }),
              None => &None,
            };
            if let Some(original_source_lines) = original_source_lines {
              let original_chunk = original_source_lines
                .get(inner_original_line as usize - 1)
                .map(|lines| {
                  let start = inner_original_column as usize;
                  let end = start + location_in_chunk as usize;
                  lines.substring(start, end)
                });
              if let Some(original_chunk) = original_chunk {
                if original_chunk.len() <= inner_chunk.len()
                  && inner_chunk
                    .as_str()
                    .get(..original_chunk.len())
                    .is_some_and(|slice| slice == original_chunk)
                {
                  inner_original_column += location_in_chunk;
                  inner_name_index = -1;
                }
              }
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
            let (source, source_content) = inner_source_index_value_mapping
              .get(&inner_source_index)
              .map(|(source, content)| (source, content.as_ref()))
              .unwrap_or((&empty_source, None));
            let mut source_mapping = source_mapping.borrow_mut();
            let mut global_index = source_mapping.get(source).copied();
            if global_index.is_none() {
              let len = source_mapping.len() as u32;
              source_mapping.insert(source.clone(), len);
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
              if let Some(name) = inner_name_index_value_mapping
                .borrow()
                .get(&inner_name_index)
              {
                let mut global_index = name_mapping.get(name).copied();
                if global_index.is_none() {
                  let len = name_mapping.len() as u32;
                  name_mapping.insert(name.clone(), len);
                  on_name(len, name);
                  global_index = Some(len);
                }
                final_name_index = global_index.unwrap() as i64;
              } else {
                final_name_index = -1;
              }
              inner_name_index_mapping.insert(inner_name_index, final_name_index);
            }
          } else if name_index >= 0 {
            let name_index = name_index as u32;
            // when we don't have an inner name,
            // but we have an outer name
            // it can be used when inner original code equals to the name
            let inner_source_content_lines = inner_source_content_lines.borrow_mut();
            let original_source_lines = match inner_source_content_lines.get(&inner_source_index) {
              Some(once_cell) => once_cell.get_or_init(|| {
                let inner_source_contents = inner_source_contents.borrow();
                match inner_source_contents.get(&inner_source_index) {
                  Some(Some(source_content)) => {
                    Some(SourceContentLines::new(source_content.clone()))
                  }
                  _ => None,
                }
              }),
              None => &None,
            };
            if let Some(original_source_lines) = original_source_lines {
              let name_index_value_mapping = name_index_value_mapping.borrow();
              let name = name_index_value_mapping.get(&name_index).unwrap();
              let original_name = original_source_lines
                .get(inner_original_line as usize - 1)
                .map_or("", |i| {
                  let start = inner_original_column as usize;
                  let end = start + name.len();
                  i.substring(start, end)
                });
              if name.as_str() == original_name {
                let mut name_index_mapping = name_index_mapping.borrow_mut();
                final_name_index = name_index_mapping.get(&name_index).copied().unwrap_or(-2);
                if final_name_index == -2 {
                  if let Some(name) = name_index_value_mapping.get(&name_index) {
                    let mut global_index = name_mapping.get(name).copied();
                    if global_index.is_none() {
                      let len = name_mapping.len() as u32;
                      name_mapping.insert(name.clone(), len);
                      on_name(len, name);
                      global_index = Some(len);
                    }
                    final_name_index = global_index.unwrap() as i64;
                  } else {
                    final_name_index = -1;
                  }
                  name_index_mapping.insert(name_index, final_name_index);
                }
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
          let name_index_value_mapping = name_index_value_mapping.borrow();
          let name = name_index_value_mapping.get(&name_index).unwrap();
          let mut global_index = name_mapping.get(name).copied();
          if global_index.is_none() {
            let len = name_mapping.len() as u32;
            name_mapping.borrow_mut().insert(name.clone(), len);
            on_name(len, name);
            global_index = Some(len);
          }
          final_name_index = global_index.unwrap() as i64;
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
        *inner_source_index.borrow_mut() = i as i64;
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
        let mut on_inner_source = |i, source: &BytesStr, source_content: Option<&BytesStr>| {
          inner_source_contents
            .borrow_mut()
            .insert(i, source_content.cloned());
          inner_source_content_lines
            .borrow_mut()
            .insert(i, Default::default());
          inner_source_index_mapping.borrow_mut().insert(i, -2);
          inner_source_index_value_mapping
            .borrow_mut()
            .insert(i, (source.clone(), source_content.cloned()));
        };
        let mut on_inner_name = |i, name: &BytesStr| {
          inner_name_index_mapping.borrow_mut().insert(i, -2);
          inner_name_index_value_mapping
            .borrow_mut()
            .insert(i, name.clone());
        };
        if options.final_source
          && options.columns
          && source_map.sources().len() == 1
          && let Some(table) =
            TokenLookupTable::new(source_content.as_str(), &inner_source_map.mappings)
        {
          for (i, source) in inner_source_map.sources().iter().enumerate() {
            on_inner_source(
              i as u32,
              get_source(inner_source_map, source).as_ref(),
              inner_source_map.get_source_content(i),
            );
          }
          for (i, name) in inner_source_map.names().iter().enumerate() {
            on_inner_name(i as u32, name);
          }
          *token_lookup.borrow_mut() = Some(table);
          return;
        }
        stream_chunks_of_source_map(
          &MapOptions {
            final_source: false,
            ..*options
          },
          TextSpan::new(source_content.as_str()),
          inner_source_map,
          &mut |chunk, mapping| {
            let mut inner_source_map_line_data = inner_source_map_line_data.borrow_mut();
            let inner_source_map_line_data_len = inner_source_map_line_data.len();
            let mapping_generated_line_len = mapping.generated_line as usize;
            if inner_source_map_line_data_len <= mapping_generated_line_len {
              inner_source_map_line_data
                .reserve(mapping_generated_line_len - inner_source_map_line_data_len + 1);
              while inner_source_map_line_data.len() <= mapping_generated_line_len {
                inner_source_map_line_data.push(SourceMapLineData {
                  mappings_data: Default::default(),
                  chunks: vec![],
                });
              }
            }
            let data = &mut inner_source_map_line_data[mapping.generated_line as usize - 1];
            data.mappings_data.reserve(5);
            data.mappings_data.push(mapping.generated_column as i64);
            data.mappings_data.push(
              mapping
                .original
                .as_ref()
                .map_or(-1, |original| original.source_index as i64),
            );
            data.mappings_data.push(
              mapping
                .original
                .as_ref()
                .map_or(-1, |original| original.original_line as i64),
            );
            data.mappings_data.push(
              mapping
                .original
                .as_ref()
                .map_or(-1, |original| original.original_column as i64),
            );
            data.mappings_data.push(
              mapping
                .original
                .and_then(|original| original.name_index)
                .map(Into::into)
                .unwrap_or(-1),
            );
            // SAFETY: final_source is false
            data.chunks.push(chunk.unwrap());
          },
          &mut on_inner_source,
          &mut on_inner_name,
        );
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
    &mut |i, name| {
      name_index_mapping.borrow_mut().insert(i, -2);
      name_index_value_mapping
        .borrow_mut()
        .insert(i, name.clone());
    },
  )
}

pub fn stream_and_get_source_and_map<'source, 'chunk>(
  options: &MapOptions,
  chunks: &'chunk dyn Chunks<'source>,
  on_chunk: OnChunk<'_, 'chunk>,
  on_source: OnSource<'_>,
  on_name: OnName<'_>,
) -> (GeneratedInfo, Option<SourceMap>) {
  let mut mappings = MapMappingsBuilder::new(options);
  let mut sources: Vec<BytesStr> = Vec::new();
  let mut sources_content: Vec<Option<BytesStr>> = Vec::new();
  let mut names: Vec<BytesStr> = Vec::new();

  let generated_info = chunks.stream(
    options,
    &mut |chunk, mapping| {
      mappings.push(mapping);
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
  let mappings = mappings.finish();
  let map = (!mappings.is_empty())
    .then(|| SourceMap::with_mappings(mappings, sources, sources_content, names));
  (generated_info, map)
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
