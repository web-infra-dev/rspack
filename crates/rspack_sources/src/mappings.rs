use std::{
  hash::{Hash, Hasher},
  sync::OnceLock,
};

use triomphe::ThinArc;
use twox_hash::XxHash64;

use crate::{
  OriginalLocation,
  decoder::MappingsDecoder,
  encoder::{FullMappingsEncoder, MappingsEncoder, create_encoder},
  line_index::LineIndex,
};

pub(crate) type MappingSlice = ThinArc<OnceLock<u64>, Mapping>;

#[derive(Clone, Default)]
pub(crate) struct Mappings {
  pub(crate) entries: Option<MappingSlice>,
}

/// A generated position and its optional original position in a source map.
///
/// Lines are one-based. Columns count UTF-16 code units from zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(
  feature = "rspack_cacheable",
  derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[repr(C)]
pub struct Mapping {
  /// Generated line.
  pub generated_line: u32,
  /// Generated column.
  pub generated_column: u32,
  original_line: u32,
  original_column: u32,
  source_index: u32,
  name_index: u32,
}

static_assertions::assert_eq_size!([u32; 6], Mapping);

const INVALID_INDEX: u32 = u32::MAX;

impl Mapping {
  /// Create a mapping. Source and name indices reserve `u32::MAX` for absence.
  #[inline]
  pub fn new(
    generated_line: u32,
    generated_column: u32,
    original: Option<OriginalLocation>,
  ) -> Self {
    match original {
      Some(original) if original.source_index != INVALID_INDEX => Self {
        generated_line,
        generated_column,
        original_line: original.original_line,
        original_column: original.original_column,
        source_index: original.source_index,
        name_index: original.name_index.unwrap_or(INVALID_INDEX),
      },
      _ => Self::unmapped(generated_line, generated_column),
    }
  }

  /// Create a segment with no original source location.
  #[inline]
  pub const fn unmapped(generated_line: u32, generated_column: u32) -> Self {
    Self {
      generated_line,
      generated_column,
      original_line: 0,
      original_column: 0,
      source_index: INVALID_INDEX,
      name_index: INVALID_INDEX,
    }
  }

  /// Return the original location if this segment maps to a source.
  #[inline]
  pub fn original(&self) -> Option<OriginalLocation> {
    if !self.has_original() {
      return None;
    }
    Some(OriginalLocation {
      source_index: self.source_index,
      original_line: self.original_line,
      original_column: self.original_column,
      name_index: self.name_index(),
    })
  }

  /// Replace the original location, or remove it with `None`.
  #[inline]
  pub fn set_original(&mut self, original: Option<OriginalLocation>) {
    *self = Self::new(self.generated_line, self.generated_column, original);
  }

  #[inline]
  pub(crate) fn has_original(&self) -> bool {
    self.source_index != INVALID_INDEX
  }

  #[inline]
  pub(crate) fn clear_name(&mut self) {
    self.name_index = INVALID_INDEX;
  }

  #[inline]
  pub(crate) fn name_index(&self) -> Option<u32> {
    (self.has_original() && self.name_index != INVALID_INDEX).then_some(self.name_index)
  }

  #[inline]
  pub(crate) fn set_name_index(&mut self, name_index: Option<u32>) {
    if self.has_original() {
      self.name_index = name_index.unwrap_or(INVALID_INDEX);
    }
  }

  #[inline]
  pub(crate) fn with_generated_position(mut self, line: u32, column: u32) -> Self {
    self.generated_line = line;
    self.generated_column = column;
    self
  }

  #[inline]
  pub(crate) fn advance_original_column(&mut self, columns: u32) {
    self.original_column += columns;
  }

  #[inline]
  pub(crate) fn from_vlq_fields(
    generated_line: u32,
    [
      generated_column,
      source_index,
      original_line,
      original_column,
      name_index,
    ]: [u32; 5],
    fields: usize,
  ) -> Option<Self> {
    let (source_index, original_line, original_column, name_index) = match fields {
      1 => (INVALID_INDEX, 0, 0, INVALID_INDEX),
      4 => (source_index, original_line, original_column, INVALID_INDEX),
      5 => (source_index, original_line, original_column, name_index),
      _ => return None,
    };
    Some(Self {
      generated_line,
      generated_column,
      original_line,
      original_column,
      source_index,
      name_index,
    })
  }

  fn fits_legacy_vlq(self) -> bool {
    const MAX_DELTA: u32 = i32::MAX as u32;
    self.generated_column <= MAX_DELTA
      && self.original_line <= MAX_DELTA
      && self.original_column <= MAX_DELTA
      && (self.source_index == INVALID_INDEX || self.source_index <= MAX_DELTA)
      && (self.name_index == INVALID_INDEX || self.name_index <= MAX_DELTA)
  }
}

impl Mappings {
  pub(crate) fn from_vlq(text: &str) -> Self {
    Self::from_entries(MappingsDecoder::new(text).collect())
  }

  pub(crate) fn from_mappings(mappings: impl Iterator<Item = Mapping>) -> Self {
    let mut builder = MappingsBuilder::new(true);
    mappings.for_each(|mapping| builder.push(mapping));
    builder.finish()
  }

  fn from_entries(entries: Vec<Mapping>) -> Self {
    Self {
      entries: (!entries.is_empty())
        .then(|| ThinArc::from_header_and_iter(OnceLock::new(), entries.into_iter())),
    }
  }

  pub(crate) fn iter(&self) -> impl Iterator<Item = Mapping> + '_ {
    self.entries().iter().copied()
  }

  pub(crate) fn is_empty(&self) -> bool {
    self.entries.is_none()
  }

  fn entries(&self) -> &[Mapping] {
    self.entries.as_ref().map_or(&[], |entries| &entries.slice)
  }

  pub(crate) fn encode(&self) -> String {
    if self.is_empty() {
      return String::new();
    }
    let mut encoder = FullMappingsEncoder::new();
    self
      .iter()
      .for_each(|mapping| encoder.encode_segment(&mapping));
    encoder.drain()
  }

  fn encoded_hash(&self) -> u64 {
    let mut hash = XxHash64::default();
    let mut encoder = FullMappingsEncoder::new();
    self.iter().for_each(|mapping| {
      encoder.encode_segment(&mapping);
      encoder.hash_output(&mut hash);
    });
    hash.finish()
  }

  pub(crate) fn size_hint(&self) -> usize {
    self.entries().len().saturating_mul(6)
  }
}

impl PartialEq for Mappings {
  fn eq(&self, other: &Self) -> bool {
    match (&self.entries, &other.entries) {
      (None, None) => true,
      (Some(left), Some(right)) => left.ptr() == right.ptr() || left.slice == right.slice,
      _ => false,
    }
  }
}

impl Eq for Mappings {}

impl Hash for Mappings {
  fn hash<H: Hasher>(&self, state: &mut H) {
    let hash = match &self.entries {
      Some(entries) => *entries.header.header.get_or_init(|| self.encoded_hash()),
      None => XxHash64::oneshot(0, b""),
    };
    hash.hash(state);
  }
}

enum MappingsBuffer {
  Entries(Vec<Mapping>),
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
      buffer: MappingsBuffer::Entries(Vec::new()),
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
    let entries = match &mut self.buffer {
      MappingsBuffer::Entries(entries) => entries,
      MappingsBuffer::Vlq(encoder) => {
        encoder.encode_mapping(&mapping, self.preserve_segments);
        return;
      }
    };

    let last = entries.last();
    if self.columns && !self.preserve_segments {
      let active =
        last.filter(|last| last.generated_line == mapping.generated_line && last.has_original());
      if let Some(last) = active {
        if !mapping.has_original() && last.generated_column == mapping.generated_column {
          return;
        }
        if last.source_index == mapping.source_index
          && last.original_line == mapping.original_line
          && last.original_column == mapping.original_column
          && last.name_index == INVALID_INDEX
          && mapping.name_index == INVALID_INDEX
        {
          return;
        }
      } else if !mapping.has_original() {
        return;
      }
    } else if !self.columns {
      if !mapping.has_original()
        || last.is_some_and(|last| last.generated_line == mapping.generated_line)
      {
        return;
      }
      mapping.generated_column = 0;
      mapping.original_column = 0;
      mapping.clear_name();
    }

    // The legacy encoder advances generated lines and uses 31-bit delta magnitudes.
    // Keep its behavior for callers constructing out-of-domain positions directly.
    if mapping.generated_line < last.map_or(1, |last| last.generated_line)
      || !mapping.fits_legacy_vlq()
    {
      let mut encoder = create_encoder(self.columns);
      for entry in entries.iter() {
        encoder.encode_mapping(entry, self.preserve_segments);
      }
      encoder.encode_mapping(&mapping, self.preserve_segments);
      self.buffer = MappingsBuffer::Vlq(encoder);
      return;
    }

    entries.push(mapping);
  }

  pub(crate) fn finish(self) -> Mappings {
    match self.buffer {
      MappingsBuffer::Entries(entries) => Mappings::from_entries(entries),
      MappingsBuffer::Vlq(mut encoder) => Mappings::from_vlq(&encoder.drain()),
    }
  }
}

/// Index the existing entries by generated line so each lookup can search columns directly.
pub(crate) struct MappingLookupTable<'a> {
  entries: &'a [Mapping],
  lines: LineIndex<'a>,
  line_offsets: Vec<u32>,
}

impl<'a> MappingLookupTable<'a> {
  pub(crate) fn new(text: &'a str, mappings: &'a Mappings) -> Option<Self> {
    let entries = &mappings.entries.as_ref()?.slice;
    let mapping_count = u32::try_from(entries.len()).ok()?;
    if text.is_empty() || text.len() > u32::MAX as usize || !text.is_ascii() {
      return None;
    }
    let lines = LineIndex::with_known_ascii(text, true);
    let mut line_offsets = Vec::with_capacity(lines.line_count() + 1);
    let mut prev_line = 0;
    let mut prev_column = 0;
    let mut line_len = 0;
    for (index, mapping) in entries.iter().enumerate() {
      let line = mapping.generated_line;
      let column = mapping.generated_column;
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
    line_offsets.push(mapping_count);
    Some(Self {
      entries,
      lines,
      line_offsets,
    })
  }

  pub(crate) fn lookup(&self, line: u32, column: u32) -> Option<(u32, OriginalLocation, &'a str)> {
    let line_idx = line.checked_sub(1)? as usize;
    let start = *self.line_offsets.get(line_idx)? as usize;
    let end = *self.line_offsets.get(line_idx + 1)? as usize;
    let text = self.lines.get(line_idx)?.line;
    let entries = &self.entries[start..end];
    let next = entries.partition_point(|mapping| mapping.generated_column <= column);
    let mapping = *entries.get(next.checked_sub(1)?)?;
    let end_col = entries
      .get(next)
      .map_or(text.len(), |mapping| mapping.generated_column as usize);
    Some((
      mapping.generated_column,
      mapping.original()?,
      &text[mapping.generated_column as usize..end_col],
    ))
  }
}
