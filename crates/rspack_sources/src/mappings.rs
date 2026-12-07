use std::{
  hash::{Hash, Hasher},
  sync::OnceLock,
};

use triomphe::ThinArc;
use twox_hash::XxHash64;

use crate::{
  Mapping, OriginalLocation,
  decoder::MappingsDecoder,
  encoder::{FullMappingsEncoder, MappingsEncoder, create_encoder},
  line_index::LineIndex,
};

pub(crate) type TokenSlice = ThinArc<OnceLock<u64>, Token>;

#[derive(Clone, Default)]
pub(crate) struct Mappings {
  pub(crate) tokens: Option<TokenSlice>,
  pub(crate) trailing_lines: usize,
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
  #[inline]
  pub(crate) fn from_vlq_fields(
    dst_line: u32,
    [dst_col, source_id, src_line, src_col, name_id]: [u32; 5],
    fields: usize,
  ) -> Option<Self> {
    let (source_id, src_line, src_col, name_id) = match fields {
      1 => (INVALID_ID, 0, 0, INVALID_ID),
      4 => (source_id, src_line, src_col, INVALID_ID),
      5 => (source_id, src_line, src_col, name_id),
      _ => return None,
    };
    Some(Self {
      dst_line,
      dst_col,
      src_line,
      src_col,
      source_id,
      name_id,
    })
  }

  fn mapping(self) -> Mapping {
    Mapping {
      generated_line: self.dst_line,
      generated_column: self.dst_col,
      original: self.original_location(),
    }
  }

  fn original_location(self) -> Option<OriginalLocation> {
    (self.source_id != INVALID_ID).then_some(OriginalLocation {
      source_index: self.source_id,
      original_line: self.src_line,
      original_column: self.src_col,
      name_index: (self.name_id != INVALID_ID).then_some(self.name_id),
    })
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

impl Mappings {
  pub(crate) fn from_vlq(text: &str) -> Self {
    Self {
      trailing_lines: text.bytes().rev().take_while(|&byte| byte == b';').count(),
      ..Self::from_tokens(MappingsDecoder::new(text).collect())
    }
  }

  pub(crate) fn from_mappings(mappings: impl Iterator<Item = Mapping>) -> Self {
    let mut builder = MappingsBuilder::new(true);
    mappings.for_each(|mapping| builder.push(mapping));
    builder.finish()
  }

  fn from_tokens(tokens: Vec<Token>) -> Self {
    Self {
      tokens: (!tokens.is_empty())
        .then(|| ThinArc::from_header_and_iter(OnceLock::new(), tokens.into_iter())),
      trailing_lines: 0,
    }
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = Mapping> + '_ {
    self.tokens().iter().copied().map(Token::mapping)
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.tokens.is_none() && self.trailing_lines == 0
  }

  fn tokens(&self) -> &[Token] {
    self.tokens.as_ref().map_or(&[], |tokens| &tokens.slice)
  }

  pub(crate) fn encode(&self) -> String {
    if self.is_empty() {
      return String::new();
    }
    let mut encoder = FullMappingsEncoder::new();
    self
      .iter()
      .for_each(|mapping| encoder.encode_segment(&mapping));
    encoder.append_empty_lines(self.trailing_lines);
    encoder.drain()
  }

  fn encoded_hash(&self) -> u64 {
    let mut hash = XxHash64::default();
    let mut encoder = FullMappingsEncoder::new();
    self.iter().for_each(|mapping| {
      encoder.encode_segment(&mapping);
      encoder.hash_output(&mut hash);
    });
    const EMPTY_LINES: &[u8; 256] = &[b';'; 256];
    for _ in 0..self.trailing_lines / EMPTY_LINES.len() {
      hash.write(EMPTY_LINES);
    }
    hash.write(&EMPTY_LINES[..self.trailing_lines % EMPTY_LINES.len()]);
    hash.finish()
  }

  pub(crate) fn size_hint(&self) -> usize {
    self
      .tokens()
      .len()
      .saturating_mul(6)
      .saturating_add(self.trailing_lines)
  }
}

impl PartialEq for Mappings {
  fn eq(&self, other: &Self) -> bool {
    self.trailing_lines == other.trailing_lines
      && match (&self.tokens, &other.tokens) {
        (None, None) => true,
        (Some(left), Some(right)) => left.ptr() == right.ptr() || left.slice == right.slice,
        _ => false,
      }
  }
}

impl Eq for Mappings {}

impl Hash for Mappings {
  fn hash<H: Hasher>(&self, state: &mut H) {
    // The shared token array always travels with its trailing line count.
    let hash = match &self.tokens {
      Some(tokens) => *tokens.header.header.get_or_init(|| self.encoded_hash()),
      None if self.trailing_lines == 0 => XxHash64::oneshot(0, b""),
      None => self.encoded_hash(),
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
  buffer: MappingsBuffer,
}

impl MappingsBuilder {
  pub(crate) fn new(columns: bool) -> Self {
    Self {
      columns,
      preserve_segments: false,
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

    let last = tokens.last();
    if self.columns && !self.preserve_segments {
      let active =
        last.filter(|last| last.dst_line == mapping.generated_line && last.source_id != INVALID_ID);
      match (active, mapping.original) {
        (None, None) => return,
        (Some(last), None) if last.dst_col == mapping.generated_column => return,
        (Some(last), Some(original))
          if last.source_id == original.source_index
            && last.src_line == original.original_line
            && last.src_col == original.original_column
            && last.name_id == INVALID_ID
            && original.name_index.is_none() =>
        {
          return;
        }
        _ => (),
      }
    } else if !self.columns {
      let Some(original) = &mut mapping.original else {
        return;
      };
      if last.is_some_and(|last| last.dst_line == mapping.generated_line) {
        return;
      }
      mapping.generated_column = 0;
      original.original_column = 0;
      original.name_index = None;
    }

    let token = Token::from(mapping);
    // The legacy encoder advances generated lines and uses 31-bit delta magnitudes.
    // Keep its behavior for callers constructing out-of-domain positions directly.
    if token.dst_line < last.map_or(1, |last| last.dst_line)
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
  }

  pub(crate) fn finish(self) -> Mappings {
    match self.buffer {
      MappingsBuffer::Tokens(tokens) => Mappings::from_tokens(tokens),
      MappingsBuffer::Vlq(mut encoder) => Mappings::from_vlq(&encoder.drain()),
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
    let tokens = &mappings.tokens.as_ref()?.slice;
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

  pub(crate) fn lookup(&self, line: u32, column: u32) -> Option<(u32, OriginalLocation, &'a str)> {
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
    Some((
      token.dst_col,
      token.original_location()?,
      &text[token.dst_col as usize..end_col],
    ))
  }
}
