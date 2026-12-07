use std::{
  borrow::Cow,
  hash::{Hash, Hasher},
  sync::OnceLock,
};

use bytes_str::BytesStr;
use serde::{Serialize, Serializer};
use triomphe::ThinArc;
use twox_hash::XxHash64;

use crate::{
  Mapping, OriginalLocation,
  decoder::MappingsDecoder,
  encoder::{FullMappingsEncoder, MappingsEncoder, create_encoder},
  line_index::LineIndex,
};

#[derive(Clone)]
pub(crate) enum Mappings {
  Empty,
  Vlq(BytesStr),
  Tokens(ThinArc<DecodedMappingsCache, Token>),
}

#[derive(Default)]
pub(crate) struct DecodedMappingsCache {
  token_hash: OnceLock<u64>,
  cached_vlq: OnceLock<Box<BytesStr>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
  feature = "rspack_cacheable",
  derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[repr(C)]
pub(crate) struct Token {
  dst_line: u32,
  dst_col: u32,
  src_line: u32,
  src_col: u32,
  source_id: u32,
  name_id: u32,
}

static_assertions::assert_eq_size!([u32; 6], Token);

const INVALID_ID: u32 = u32::MAX;

impl From<Mapping> for Token {
  fn from(mapping: Mapping) -> Self {
    let original = mapping.original;
    Self {
      dst_line: mapping.generated_line,
      dst_col: mapping.generated_column,
      src_line: original.map_or(0, |location| location.original_line),
      src_col: original.map_or(0, |location| location.original_column),
      source_id: original.map_or(INVALID_ID, |location| location.source_index),
      name_id: original
        .and_then(|location| location.name_index)
        .unwrap_or(INVALID_ID),
    }
  }
}

impl Token {
  fn mapping(self) -> Mapping {
    Mapping {
      generated_line: self.dst_line,
      generated_column: self.dst_col,
      original: (self.source_id != INVALID_ID).then_some(OriginalLocation {
        source_index: self.source_id,
        original_line: self.src_line,
        original_column: self.src_col,
        name_index: (self.name_id != INVALID_ID).then_some(self.name_id),
      }),
    }
  }

  fn fits_legacy_vlq(self) -> bool {
    const MAX_DELTA: u32 = i32::MAX as u32;
    self.dst_col <= MAX_DELTA
      && self.src_line <= MAX_DELTA
      && self.src_col <= MAX_DELTA
      && (self.source_id == INVALID_ID || self.source_id <= MAX_DELTA)
      && (self.name_id == INVALID_ID || self.name_id <= MAX_DELTA)
  }
}

pub(crate) enum MappingIter<'a> {
  Empty,
  Vlq(MappingsDecoder<'a>),
  Tokens(std::slice::Iter<'a, Token>),
}

impl Iterator for MappingIter<'_> {
  type Item = Mapping;

  #[inline]
  fn next(&mut self) -> Option<Mapping> {
    match self {
      Self::Empty => None,
      Self::Vlq(iter) => iter.next(),
      Self::Tokens(iter) => iter.next().copied().map(Token::mapping),
    }
  }

  fn for_each<F: FnMut(Mapping)>(self, f: F) {
    match self {
      Self::Empty => (),
      Self::Vlq(iter) => iter.for_each(f),
      Self::Tokens(iter) => iter.copied().map(Token::mapping).for_each(f),
    }
  }
}

impl Mappings {
  pub(crate) fn from_mappings(mappings: impl Iterator<Item = Mapping>) -> Self {
    let mut builder = MappingsBuilder::new(true);
    mappings.for_each(|mapping| builder.push(mapping));
    builder.finish()
  }

  fn from_tokens(tokens: Vec<Token>) -> Self {
    if tokens.is_empty() {
      return Self::Empty;
    }
    Self::Tokens(ThinArc::from_header_and_iter(
      DecodedMappingsCache::default(),
      tokens.into_iter(),
    ))
  }

  pub(crate) fn iter(&self) -> MappingIter<'_> {
    match self {
      Self::Empty => MappingIter::Empty,
      Self::Vlq(text) => MappingIter::Vlq(MappingsDecoder::new(text)),
      Self::Tokens(tokens) => MappingIter::Tokens(tokens.slice.iter()),
    }
  }

  pub(crate) fn is_empty(&self) -> bool {
    matches!(self, Self::Empty)
  }

  fn cache(&self) -> Option<&DecodedMappingsCache> {
    match self {
      Self::Tokens(tokens) => Some(&tokens.header.header),
      _ => None,
    }
  }

  fn encode(&self) -> String {
    let mut encoder = FullMappingsEncoder::new();
    self
      .iter()
      .for_each(|mapping| encoder.encode_segment(&mapping));
    encoder.drain()
  }

  pub(crate) fn encoded(&self) -> Cow<'_, str> {
    match self {
      Self::Empty => Cow::Borrowed(""),
      Self::Vlq(text) => Cow::Borrowed(text),
      _ => {
        if let Some(encoded) = self.cache().and_then(|cache| cache.cached_vlq.get()) {
          Cow::Borrowed(encoded)
        } else {
          Cow::Owned(self.encode())
        }
      }
    }
  }

  pub(crate) fn as_vlq(&self) -> &str {
    match self {
      Self::Empty => "",
      Self::Vlq(text) => text,
      _ => self
        .cache()
        .expect("token mappings have a cache")
        .cached_vlq
        .get_or_init(|| Box::new(self.encode().into())),
    }
  }

  pub(crate) fn make_vlq(&mut self) {
    if let Some(cache) = self.cache() {
      let text = cache
        .cached_vlq
        .get()
        .map_or_else(|| self.encode().into(), |text| (**text).clone());
      *self = Self::from(text);
    }
  }

  pub(crate) fn size_hint(&self) -> usize {
    match self {
      Self::Empty => 0,
      Self::Vlq(text) => text.len(),
      Self::Tokens(tokens) => tokens.slice.len().saturating_mul(6),
    }
  }
}

impl From<BytesStr> for Mappings {
  fn from(text: BytesStr) -> Self {
    if text.is_empty() {
      Self::Empty
    } else {
      Self::Vlq(text)
    }
  }
}

impl Serialize for Mappings {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&self.encoded())
  }
}

impl PartialEq for Mappings {
  fn eq(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Empty, Self::Empty) => true,
      (Self::Vlq(left), Self::Vlq(right)) => left == right,
      (Self::Tokens(left), Self::Tokens(right)) => {
        left.ptr() == right.ptr() || left.slice == right.slice
      }
      (Self::Empty, _) | (_, Self::Empty) => false,
      (Self::Vlq(_), Self::Tokens(_)) | (Self::Tokens(_), Self::Vlq(_)) => {
        self.encoded() == other.encoded()
      }
    }
  }
}

impl Eq for Mappings {}

impl Hash for Mappings {
  fn hash<H: Hasher>(&self, state: &mut H) {
    // Hash the same VLQ bytes for both representations. Decoded maps feed a
    // reusable encoder buffer to the hasher without retaining a second copy.
    let hash = match self {
      Self::Vlq(text) => XxHash64::oneshot(0, text.as_bytes()),
      Self::Empty => XxHash64::oneshot(0, b""),
      _ => *self
        .cache()
        .expect("token mappings have a cache")
        .token_hash
        .get_or_init(|| {
          let mut hash = XxHash64::default();
          let mut encoder = FullMappingsEncoder::new();
          self.iter().for_each(|mapping| {
            encoder.encode_segment(&mapping);
            encoder.hash_output(&mut hash);
          });
          hash.finish()
        }),
    };
    hash.hash(state);
  }
}

enum MappingsBuffer {
  Tokens(Vec<Token>),
  Vlq(MappingsEncoder),
}

pub(crate) struct MappingsBuilder {
  columns: bool,
  preserve_segments: bool,
  last: Option<Mapping>,
  buffer: MappingsBuffer,
}

impl MappingsBuilder {
  pub(crate) fn new(columns: bool) -> Self {
    Self {
      columns,
      preserve_segments: false,
      last: None,
      buffer: MappingsBuffer::Tokens(Vec::new()),
    }
  }

  pub(crate) fn from_ordered_segments(mappings: impl Iterator<Item = Mapping>) -> Mappings {
    let mut builder = Self {
      preserve_segments: true,
      ..Self::new(true)
    };
    mappings.for_each(|mapping| builder.push(mapping));
    builder.finish()
  }

  pub(crate) fn push(&mut self, mut mapping: Mapping) {
    let tokens = match &mut self.buffer {
      MappingsBuffer::Tokens(tokens) => tokens,
      MappingsBuffer::Vlq(encoder) => {
        encoder.encode_mapping(&mapping, self.preserve_segments);
        return;
      }
    };

    if self.columns && !self.preserve_segments {
      let active = self
        .last
        .filter(|last| last.generated_line == mapping.generated_line && last.original.is_some());
      match (active, mapping.original) {
        (None, None) => return,
        (Some(last), None) if last.generated_column == mapping.generated_column => return,
        (Some(last), Some(original))
          if original.name_index.is_none() && last.original == Some(original) =>
        {
          return;
        }
        _ => (),
      }
    } else if !self.columns {
      let Some(original) = &mut mapping.original else {
        return;
      };
      if self
        .last
        .is_some_and(|last| last.generated_line == mapping.generated_line)
      {
        return;
      }
      mapping.generated_column = 0;
      original.original_column = 0;
      original.name_index = None;
    }

    let token = Token::from(mapping);
    // The legacy encoder advances generated lines and uses 31-bit delta magnitudes.
    // Keep its behavior for callers constructing out-of-domain positions directly.
    if token.dst_line < self.last.map_or(1, |last| last.generated_line)
      || !token.fits_legacy_vlq()
      || mapping.original.is_some_and(|original| {
        original.source_index == INVALID_ID || original.name_index == Some(INVALID_ID)
      })
    {
      let mut encoder = create_encoder(self.columns);
      for token in tokens.iter().copied() {
        encoder.encode_mapping(&token.mapping(), self.preserve_segments);
      }
      encoder.encode_mapping(&mapping, self.preserve_segments);
      self.buffer = MappingsBuffer::Vlq(encoder);
      return;
    }

    tokens.push(token);
    self.last = Some(mapping);
  }

  pub(crate) fn finish(self) -> Mappings {
    match self.buffer {
      MappingsBuffer::Tokens(tokens) => Mappings::from_tokens(tokens),
      MappingsBuffer::Vlq(mut encoder) => Mappings::from(BytesStr::from(encoder.drain())),
    }
  }
}

/// Index the existing tokens by generated line so each lookup can search columns directly.
pub(crate) struct TokenLookupTable<'a> {
  tokens: &'a [Token],
  lines: LineIndex<'a>,
  line_offsets: Vec<u32>,
}

impl<'a> TokenLookupTable<'a> {
  pub(crate) fn new(text: &'a str, mappings: &'a Mappings) -> Option<Self> {
    let Mappings::Tokens(tokens) = mappings else {
      return None;
    };
    let tokens = &tokens.slice;
    let token_count = u32::try_from(tokens.len()).ok()?;
    if text.is_empty() || text.len() > u32::MAX as usize || !text.is_ascii() {
      return None;
    }
    let lines = LineIndex::with_known_ascii(text, true);
    let mut line_offsets = Vec::with_capacity(lines.line_count() + 1);
    let mut prev_line = 0;
    let mut prev_column = 0;
    let mut line_len = 0;
    for (index, token) in tokens.iter().enumerate() {
      let line = token.dst_line;
      let column = token.dst_col;
      if line != prev_line {
        if line <= prev_line {
          return None;
        }
        line_len = lines.get(line as usize - 1)?.line.len();
        line_offsets.resize(line as usize, index as u32);
      } else if column <= prev_column {
        return None;
      }
      // The streaming path drops zero-length chunks and out-of-bounds positions.
      if column as usize >= line_len {
        return None;
      }
      prev_line = line;
      prev_column = column;
    }
    line_offsets.push(token_count);
    Some(Self {
      tokens,
      lines,
      line_offsets,
    })
  }

  pub(crate) fn lookup_token(&self, line: u32, column: u32) -> Option<(Mapping, &'a str)> {
    let line_idx = line.checked_sub(1)? as usize;
    let start = *self.line_offsets.get(line_idx)? as usize;
    let end = *self.line_offsets.get(line_idx + 1)? as usize;
    let text = self.lines.get(line_idx)?.line;
    let tokens = &self.tokens[start..end];
    let next = tokens.partition_point(|token| token.dst_col <= column);
    let token = *tokens.get(next.checked_sub(1)?)?;
    let end_col = tokens
      .get(next)
      .map_or(text.len(), |token| token.dst_col as usize);
    Some((token.mapping(), &text[token.dst_col as usize..end_col]))
  }
}
