use std::hash::Hasher;

use rustc_hash::FxHasher;
use triomphe::ThinArc;
use zerocopy::{Immutable, IntoBytes};

use crate::{decoder::MappingsDecoder, encoder::MappingsEncoder, line_index::LineIndex};

pub(crate) type Mappings = ThinArc<(), Mapping>;

/// A generated position and its optional original position in a source map.
///
/// Lines are one-based. Columns count UTF-16 code units from zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Immutable, IntoBytes)]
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
  /// Original line, or zero for an unmapped segment.
  pub original_line: u32,
  /// Original column.
  pub original_column: u32,
  /// Source table index, or [`Self::INVALID_INDEX`] for an unmapped segment.
  pub source_index: u32,
  /// Name table index, or [`Self::INVALID_INDEX`] when there is no name.
  pub name_index: u32,
}

static_assertions::assert_eq_size!([u32; 6], Mapping);

impl Mapping {
  /// The sentinel for an absent source or name table index.
  pub const INVALID_INDEX: u32 = u32::MAX;

  /// Original fields for a generated-only segment. Set the generated position using struct update.
  pub const UNMAPPED: Self = Self {
    generated_line: 0,
    generated_column: 0,
    original_line: 0,
    original_column: 0,
    source_index: Self::INVALID_INDEX,
    name_index: Self::INVALID_INDEX,
  };

  #[inline]
  pub(crate) fn has_original(&self) -> bool {
    self.source_index != Mapping::INVALID_INDEX
  }

  #[inline]
  pub(crate) fn name_index(&self) -> Option<u32> {
    (self.has_original() && self.name_index != Mapping::INVALID_INDEX).then_some(self.name_index)
  }

  #[inline]
  pub(crate) fn set_name_index(&mut self, name_index: Option<u32>) {
    if self.has_original() {
      self.name_index = name_index.unwrap_or(Mapping::INVALID_INDEX);
    }
  }
}

pub(crate) fn mappings_from_vlq(text: &str) -> Option<Mappings> {
  share_mappings(MappingsDecoder::new(text).collect())
}

fn share_mappings(entries: Vec<Mapping>) -> Option<Mappings> {
  (!entries.is_empty()).then(|| ThinArc::from_header_and_iter((), entries.into_iter()))
}

pub(crate) fn encode_mapping_segments(entries: &[Mapping]) -> String {
  if entries.is_empty() {
    return String::new();
  }
  let mut encoder = MappingsEncoder::new();
  for mapping in entries {
    encoder.encode_segment(mapping);
  }
  encoder.drain()
}

pub(crate) fn mappings_hash(mappings: Option<&Mappings>) -> u64 {
  let mut hash = FxHasher::default();
  if let Some(mappings) = mappings {
    hash.write(mappings.slice.as_bytes());
  }
  hash.finish()
}

pub(crate) struct MappingsBuilder {
  columns: bool,
  preserve_segments: bool,
  entries: Vec<Mapping>,
}

impl MappingsBuilder {
  pub(crate) fn new(columns: bool) -> Self {
    Self {
      columns,
      preserve_segments: false,
      entries: Vec::new(),
    }
  }

  pub(crate) fn collect(
    mappings: impl IntoIterator<Item = Mapping>,
    preserve_segments: bool,
  ) -> Option<Mappings> {
    let mut builder = Self {
      preserve_segments,
      ..Self::new(true)
    };
    for mapping in mappings {
      builder.push(mapping);
    }
    builder.finish()
  }

  pub(crate) fn push(&mut self, mut mapping: Mapping) {
    let last = self.entries.last();
    if mapping.generated_line < last.map_or(1, |last| last.generated_line) {
      return;
    }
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
          && last.name_index == Mapping::INVALID_INDEX
          && mapping.name_index == Mapping::INVALID_INDEX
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
      mapping.name_index = Mapping::INVALID_INDEX;
    }

    self.entries.push(mapping);
  }

  pub(crate) fn finish(self) -> Option<Mappings> {
    share_mappings(self.entries)
  }
}

/// Index the existing entries by generated line so each lookup can search columns directly.
pub(crate) struct MappingLookupTable<'a> {
  entries: &'a [Mapping],
  lines: LineIndex<'a>,
  line_offsets: Vec<u32>,
}

impl<'a> MappingLookupTable<'a> {
  pub(crate) fn new(text: &'a str, entries: &'a [Mapping]) -> Option<Self> {
    if entries.is_empty() {
      return None;
    }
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

  pub(crate) fn lookup(&self, line: u32, column: u32) -> Option<(Mapping, &'a str)> {
    let line_idx = line.checked_sub(1)? as usize;
    let start = *self.line_offsets.get(line_idx)? as usize;
    let end = *self.line_offsets.get(line_idx + 1)? as usize;
    let text = self.lines.get(line_idx)?.line;
    let entries = &self.entries[start..end];
    let next = entries.partition_point(|mapping| mapping.generated_column <= column);
    let mapping = *entries.get(next.checked_sub(1)?)?;
    if !mapping.has_original() {
      return None;
    }
    let end_col = entries
      .get(next)
      .map_or(text.len(), |mapping| mapping.generated_column as usize);
    Some((mapping, &text[mapping.generated_column as usize..end_col]))
  }
}
