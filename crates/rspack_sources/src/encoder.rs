use std::mem::MaybeUninit;

use crate::Mapping;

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
fn encode_vlq_into(buf: &mut [MaybeUninit<u8>], mut pos: usize, a: u32, b: u32) -> usize {
  if a == b {
    buf[pos].write(b'A');
    return pos + 1;
  }

  // A delta between two u32 columns needs one more bit for its sign.
  let mut num = (u64::from(a.abs_diff(b)) << 1) | u64::from(a < b);

  if num < 0b100000 {
    buf[pos].write(B64_CHARS[num as usize]);
    return pos + 1;
  }

  if num < (1 << 10) {
    // Fast path for 2-byte VLQ values (deltas up to +-511).
    buf[pos].write(B64_CHARS[((num & 0b11111) | (1 << 5)) as usize]);
    buf[pos + 1].write(B64_CHARS[(num >> 5) as usize]);
    return pos + 2;
  }

  loop {
    let mut digit = num & 0b11111;
    num >>= 5;
    if num > 0 {
      digit |= 1 << 5;
    }
    buf[pos].write(B64_CHARS[digit as usize]);
    pos += 1;
    if num == 0 {
      break;
    }
  }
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
    let spare = &mut self.mappings.spare_capacity_mut()[..MAX_FULL_SEGMENT_BYTES];
    let mut pos = 0;
    if write_comma {
      spare[pos].write(b',');
      pos += 1;
    }

    pos = encode_vlq_into(spare, pos, mapping.generated_column, self.current_column);
    self.current_column = mapping.generated_column;

    if let Some(original) = &mapping.original {
      self.active_mapping = true;
      if original.source_index == self.current_source_index {
        spare[pos].write(b'A');
        pos += 1;
      } else {
        pos = encode_vlq_into(spare, pos, original.source_index, self.current_source_index);
        self.current_source_index = original.source_index;
      }
      if original.original_line == self.current_original_line {
        spare[pos].write(b'A');
        pos += 1;
      } else {
        pos = encode_vlq_into(
          spare,
          pos,
          original.original_line,
          self.current_original_line,
        );
        self.current_original_line = original.original_line;
      }
      if original.original_column == self.current_original_column {
        spare[pos].write(b'A');
        pos += 1;
      } else {
        pos = encode_vlq_into(
          spare,
          pos,
          original.original_column,
          self.current_original_column,
        );
        self.current_original_column = original.original_column;
      }
      if let Some(name_index) = original.name_index {
        pos = encode_vlq_into(spare, pos, name_index, self.current_name_index);
        self.current_name_index = name_index;
        self.active_name = true;
      } else {
        self.active_name = false;
      }
    } else {
      self.active_mapping = false;
    }

    // SAFETY: `spare[..pos]` was initialized above via `MaybeUninit::write` and
    // `pos <= MAX_FULL_SEGMENT_BYTES <= spare_capacity_mut().len()`.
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

pub(crate) struct LinesOnlyMappingsEncoder {
  last_written_line: u32,
  current_line: u32,
  current_source_index: u32,
  current_original_line: u32,
  mappings: Vec<u8>,
}

impl LinesOnlyMappingsEncoder {
  pub fn new() -> Self {
    Self {
      last_written_line: 0,
      current_line: 1,
      current_source_index: 0,
      current_original_line: 1,
      mappings: Vec::with_capacity(INITIAL_MAPPINGS_CAPACITY),
    }
  }
}

impl LinesOnlyMappingsEncoder {
  #[inline(always)]
  #[allow(unsafe_code)]
  fn encode(&mut self, mapping: &Mapping) {
    if let Some(original) = &mapping.original {
      if self.last_written_line == mapping.generated_line {
        // avoid writing multiple original mappings per line
        return;
      }
      self.last_written_line = mapping.generated_line;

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
  fn drain(&mut self) -> String {
    unsafe {
      // SAFETY: The `mappings` field in the source map consists solely of ASCII characters.
      String::from_utf8_unchecked(std::mem::take(&mut self.mappings))
    }
  }
}
