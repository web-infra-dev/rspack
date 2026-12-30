use std::mem::MaybeUninit;

use crate::{Mapping, SourceMap};

const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
// Covers common short mappings while keeping empty/no-map encoders cheap.
const INITIAL_MAPPINGS_CAPACITY: usize = 512;
// A delta between two u32 values has up to 33 bits (32-bit magnitude + sign),
// which encodes in at most ceil(33 / 5) = 7 base64 VLQ bytes.
const MAX_VLQ_BYTES: usize = 7;
// Up to 1 separator (',') + 5 VLQ fields per segment.
const MAX_FULL_SEGMENT_BYTES: usize = 1 + 5 * MAX_VLQ_BYTES;
// Up to 2 fixed 'A' bytes + 2 VLQ fields per line-only segment.
const MAX_LINES_ONLY_SEGMENT_BYTES: usize = 2 + 2 * MAX_VLQ_BYTES;

#[inline(always)]
fn write_vlq(a: u32, b: u32, mut write_byte: impl FnMut(u8)) {
  if a == b {
    write_byte(b'A');
    return;
  }

  // A delta between two u32 columns needs one more bit for its sign.
  let mut num = (u64::from(a.abs_diff(b)) << 1) | u64::from(a < b);

  if num < 0b100000 {
    write_byte(B64_CHARS[num as usize]);
    return;
  }

  if num < (1 << 10) {
    // Fast path for 2-byte VLQ values (deltas up to +-511).
    write_byte(B64_CHARS[((num & 0b11111) | (1 << 5)) as usize]);
    write_byte(B64_CHARS[(num >> 5) as usize]);
    return;
  }

  loop {
    let mut digit = num & 0b11111;
    num >>= 5;
    if num > 0 {
      digit |= 1 << 5;
    }
    write_byte(B64_CHARS[digit as usize]);
    if num == 0 {
      break;
    }
  }
}

#[inline(always)]
fn encode_vlq_into(buf: &mut [MaybeUninit<u8>], mut pos: usize, a: u32, b: u32) -> usize {
  write_vlq(a, b, |byte| {
    buf[pos].write(byte);
    pos += 1;
  });
  pos
}

pub(crate) enum MappingsEncoder {
  Full(FullMappingsEncoder),
  LinesOnly(LinesOnlyMappingsEncoder),
}

impl MappingsEncoder {
  #[inline(always)]
  pub fn encode(&mut self, mapping: &Mapping) {
    match self {
      MappingsEncoder::Full(enc) => enc.encode(mapping),
      MappingsEncoder::LinesOnly(enc) => enc.encode(mapping),
    }
  }

  #[inline]
  pub fn drain(&mut self) -> String {
    let mut mappings = match self {
      MappingsEncoder::Full(enc) => enc.drain(),
      MappingsEncoder::LinesOnly(enc) => enc.drain(),
    };
    mappings.shrink_to_fit();
    mappings
  }
}

pub fn create_encoder(columns: bool) -> MappingsEncoder {
  if columns {
    MappingsEncoder::Full(FullMappingsEncoder::new())
  } else {
    MappingsEncoder::LinesOnly(LinesOnlyMappingsEncoder::new())
  }
}

pub(crate) struct FullMappingsEncoder {
  current_line: u32,
  current_column: u32,
  current_original_line: u32,
  current_original_column: u32,
  current_source_index: u32,
  current_name_index: u32,
  active_mapping: bool,
  active_name: bool,
  initial: bool,
  mappings: Vec<u8>,
}

impl FullMappingsEncoder {
  pub fn new() -> Self {
    Self {
      current_line: 1,
      current_column: 0,
      current_original_line: 1,
      current_original_column: 0,
      current_source_index: 0,
      current_name_index: 0,
      active_mapping: false,
      active_name: false,
      initial: true,
      mappings: Vec::with_capacity(INITIAL_MAPPINGS_CAPACITY),
    }
  }
}

impl FullMappingsEncoder {
  #[inline(always)]
  fn encode(&mut self, mapping: &Mapping) {
    if self.active_mapping && self.current_line == mapping.generated_line {
      // A mapping is still active
      if mapping.original.as_ref().is_some_and(|original| {
        original.source_index == self.current_source_index
          && original.original_line == self.current_original_line
          && original.original_column == self.current_original_column
          && !self.active_name
          && original.name_index.is_none()
      }) {
        // avoid repeating the same original mapping
        return;
      }
      if mapping.original.is_none() && mapping.generated_column == self.current_column {
        // avoid shadowing the active mapping with a generated-only mapping
        // at the same position, consumers would resolve it to nothing
        return;
      }
    } else {
      // No mapping is active
      if mapping.original.is_none() {
        // avoid writing unnecessary generated mappings
        return;
      }
    }

    self.encode_segment(mapping);
  }

  /// Write a segment verbatim after the caller has resolved mapping boundaries.
  #[inline(always)]
  #[allow(unsafe_code)]
  pub(crate) fn encode_segment(&mut self, mapping: &Mapping) {
    let write_comma = if self.current_line < mapping.generated_line {
      let count = (mapping.generated_line - self.current_line) as usize;
      let new_len = self.mappings.len() + count;
      self.mappings.resize(new_len, b';');
      self.current_line = mapping.generated_line;
      self.current_column = 0;
      self.initial = false;
      false
    } else if self.initial {
      self.initial = false;
      false
    } else {
      true
    };

    self.mappings.reserve(MAX_FULL_SEGMENT_BYTES);
    let base_len = self.mappings.len();
    let spare = self.mappings.spare_capacity_mut().as_mut_ptr();
    let mut pos = 0;
    let mut write_byte = |byte| {
      // SAFETY: The Vec does not grow during emission. The reservation covers
      // one optional comma and at most five VLQs of seven bytes each, all
      // written consecutively starting at the first spare byte.
      unsafe { spare.add(pos).write(MaybeUninit::new(byte)) };
      pos += 1;
    };
    if write_comma {
      write_byte(b',');
    }

    write_vlq(
      mapping.generated_column,
      self.current_column,
      &mut write_byte,
    );
    self.current_column = mapping.generated_column;

    if let Some(original) = &mapping.original {
      self.active_mapping = true;
      if original.source_index == self.current_source_index {
        write_byte(b'A');
      } else {
        write_vlq(
          original.source_index,
          self.current_source_index,
          &mut write_byte,
        );
        self.current_source_index = original.source_index;
      }
      if original.original_line == self.current_original_line {
        write_byte(b'A');
      } else {
        write_vlq(
          original.original_line,
          self.current_original_line,
          &mut write_byte,
        );
        self.current_original_line = original.original_line;
      }
      if original.original_column == self.current_original_column {
        write_byte(b'A');
      } else {
        write_vlq(
          original.original_column,
          self.current_original_column,
          &mut write_byte,
        );
        self.current_original_column = original.original_column;
      }
      if let Some(name_index) = original.name_index {
        write_vlq(name_index, self.current_name_index, &mut write_byte);
        self.current_name_index = name_index;
        self.active_name = true;
      } else {
        self.active_name = false;
      }
    } else {
      self.active_mapping = false;
    }

    // SAFETY: `write_byte` initialized exactly `pos` bytes after `base_len`,
    // all within the reserved capacity.
    unsafe {
      self.mappings.set_len(base_len + pos);
    }
  }

  #[allow(unsafe_code)]
  #[inline]
  pub(crate) fn drain(&mut self) -> String {
    unsafe {
      // SAFETY: The `mappings` field in the source map consists solely of ASCII characters.
      String::from_utf8_unchecked(std::mem::take(&mut self.mappings))
    }
  }
}

/// Delta bases after the last emitted line, independent of trailing unmapped text.
pub(crate) struct LineMappingEnd {
  pub(crate) generated_line: u32,
  source_index: u32,
  original_line: u32,
}

pub(crate) struct LinesOnlyMappingsEncoder {
  max_source_index: u32,
  last_written_line: u32,
  current_line: u32,
  current_source_index: u32,
  current_original_line: u32,
  mappings: Vec<u8>,
}

impl LinesOnlyMappingsEncoder {
  pub fn new() -> Self {
    Self {
      max_source_index: 0,
      last_written_line: 0,
      current_line: 1,
      current_source_index: 0,
      current_original_line: 1,
      mappings: Vec::with_capacity(INITIAL_MAPPINGS_CAPACITY),
    }
  }
}

impl LinesOnlyMappingsEncoder {
  pub(crate) fn mapping_end(&self, source_count: usize) -> Option<LineMappingEnd> {
    // A cached stream with an invalid source index needs normal replay filtering.
    ((self.max_source_index as usize) < source_count).then_some(LineMappingEnd {
      generated_line: self.last_written_line,
      source_index: self.current_source_index,
      original_line: self.current_original_line,
    })
  }

  pub(crate) fn append_cached_lines(
    &mut self,
    map: &SourceMap,
    end: &LineMappingEnd,
    line_offset: u32,
    source_indices: &[u32],
  ) {
    let base = source_indices[0];
    let mut mappings = map.decoded_mappings();
    // A shared line may already have a mapping. Deduplication can also
    // change source deltas. In either case apply the usual per-line rules.
    if self.last_written_line > line_offset
      || !source_indices
        .iter()
        .enumerate()
        .all(|(i, &index)| index.checked_sub(base) == Some(i as u32))
    {
      for mut mapping in mappings {
        mapping.generated_line += line_offset;
        if let Some(original) = &mut mapping.original {
          original.source_index = source_indices[original.source_index as usize];
        }
        self.encode(&mapping);
      }
      return;
    }

    // Only the first segment depends on the preceding child's delta bases.
    // Lines-only maps have no name field and at most one segment per line.
    let mut first = mappings.next().expect("cached line maps are non-empty");
    first.generated_line += line_offset;
    if let Some(original) = &mut first.original {
      original.source_index += base;
    }
    self.encode(&first);
    let segments = map.mappings().trim_start_matches(';');
    if let Some(separator) = segments.find(';') {
      self
        .mappings
        .extend_from_slice(&segments.as_bytes()[separator..]);
    }
    self.current_line = line_offset + end.generated_line;
    self.last_written_line = self.current_line;
    self.current_source_index = base + end.source_index;
    self.max_source_index = self
      .max_source_index
      .max(source_indices[source_indices.len() - 1]);
    self.current_original_line = end.original_line;
  }

  #[inline(always)]
  #[allow(unsafe_code)]
  pub(crate) fn encode(&mut self, mapping: &Mapping) {
    if let Some(original) = &mapping.original {
      if self.last_written_line >= mapping.generated_line {
        // Keep the first original mapping per line and never move backwards.
        return;
      }
      self.last_written_line = mapping.generated_line;
      self.max_source_index = self.max_source_index.max(original.source_index);

      let line_delta = mapping.generated_line - self.current_line;
      if line_delta > 0 {
        let new_len = self.mappings.len() + line_delta as usize;
        self.mappings.resize(new_len, b';');
      }

      self.current_line = mapping.generated_line;

      self.mappings.reserve(MAX_LINES_ONLY_SEGMENT_BYTES);
      let base_len = self.mappings.len();
      let spare = &mut self.mappings.spare_capacity_mut()[..MAX_LINES_ONLY_SEGMENT_BYTES];
      let pos = if original.source_index == self.current_source_index {
        if original.original_line == self.current_original_line + 1 {
          self.current_original_line = original.original_line;
          spare[0].write(b'A');
          spare[1].write(b'A');
          spare[2].write(b'C');
          spare[3].write(b'A');
          4
        } else {
          spare[0].write(b'A');
          spare[1].write(b'A');
          let pos = encode_vlq_into(spare, 2, original.original_line, self.current_original_line);
          self.current_original_line = original.original_line;
          spare[pos].write(b'A');
          pos + 1
        }
      } else {
        spare[0].write(b'A');
        let pos = encode_vlq_into(spare, 1, original.source_index, self.current_source_index);
        self.current_source_index = original.source_index;
        let pos = encode_vlq_into(
          spare,
          pos,
          original.original_line,
          self.current_original_line,
        );
        self.current_original_line = original.original_line;
        spare[pos].write(b'A');
        pos + 1
      };
      // SAFETY: `spare[..pos]` was initialized above via `MaybeUninit::write` and
      // `pos <= MAX_LINES_ONLY_SEGMENT_BYTES <= spare_capacity_mut().len()`.
      unsafe {
        self.mappings.set_len(base_len + pos);
      }
    }
  }

  #[allow(unsafe_code)]
  #[inline]
  pub(crate) fn drain(&mut self) -> String {
    unsafe {
      // SAFETY: The `mappings` field in the source map consists solely of ASCII characters.
      String::from_utf8_unchecked(std::mem::take(&mut self.mappings))
    }
  }
}
