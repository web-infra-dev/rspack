use std::{mem::MaybeUninit, num::NonZeroUsize};

use crate::{
  Mapping, SourceMap,
  decoder::{MappingsDecoder, decode_first_name_index, visit_name_indices},
};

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

// Adjacent segments often share the same source and original line.
// Emit a zero delta without writing the unchanged value back to the encoder.
#[inline(always)]
fn encode_original_field(
  buf: &mut [MaybeUninit<u8>],
  pos: usize,
  value: u32,
  previous: &mut u32,
) -> usize {
  if value == *previous {
    buf[pos].write(b'A');
    return pos + 1;
  }
  let end = encode_vlq_into(buf, pos, value, *previous);
  *previous = value;
  end
}

#[inline(always)]
fn encode_vlq_into(buf: &mut [MaybeUninit<u8>], mut pos: usize, a: u32, b: u32) -> usize {
  encode_vlq(a, b, |digit| {
    buf[pos].write(digit);
    pos += 1;
  });
  pos
}

#[inline(always)]
fn encode_vlq(a: u32, b: u32, mut push: impl FnMut(u8)) {
  if a == b {
    push(b'A');
    return;
  }

  // A delta between two u32 columns needs one more bit for its sign.
  let mut num = (u64::from(a.abs_diff(b)) << 1) | u64::from(a < b);

  if num < 0b100000 {
    push(B64_CHARS[num as usize]);
    return;
  }

  if num < (1 << 10) {
    // Fast path for 2-byte VLQ values (deltas up to +-511).
    push(B64_CHARS[((num & 0b11111) | (1 << 5)) as usize]);
    push(B64_CHARS[(num >> 5) as usize]);
    return;
  }

  loop {
    let mut digit = num & 0b11111;
    num >>= 5;
    if num > 0 {
      digit |= 1 << 5;
    }
    push(B64_CHARS[digit as usize]);
    if num == 0 {
      break;
    }
  }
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
  state: FullEncoderState,
  mappings: Vec<u8>,
}

/// The encoder must resume at the last encoded position, which may be
/// earlier than the end of the generated text.
#[derive(Clone, Copy)]
pub(crate) struct FullEncoderState {
  pub(crate) generated_line: u32,
  pub(crate) generated_column: u32,
  original_line: u32,
  original_column: u32,
  source_index: u32,
  name_index: u32,
  first_name_offset: Option<NonZeroUsize>,
  pub(crate) active_mapping: bool,
  active_name: bool,
}

impl FullEncoderState {
  fn record_first_name(&mut self, offset: usize) {
    if self.first_name_offset.is_none() {
      // A name always follows the four location fields.
      self.first_name_offset = NonZeroUsize::new(offset);
    }
  }
}

// A constant offset preserves every delta within the child.
fn uniform_index_offset(indices: &[u32]) -> Option<u32> {
  let base = indices.first().copied().unwrap_or_default();
  indices
    .iter()
    .enumerate()
    .all(|(i, &index)| index.checked_sub(base) == Some(i as u32))
    .then_some(base)
}

impl FullMappingsEncoder {
  pub(crate) fn into_state(self) -> FullEncoderState {
    self.state
  }

  pub(crate) fn can_append_at_line_offset(&self, line_offset: u32) -> bool {
    self.mappings.is_empty() || self.state.generated_line <= line_offset
  }

  /// A constant source offset preserves all position deltas after the first
  /// segment. Names have their own delta base, independent of positions.
  pub(crate) fn append_cached_columns(
    &mut self,
    map: &SourceMap,
    child: &FullEncoderState,
    line_offset: u32,
    source_remap: &[u32],
    name_remap: &[u32],
  ) {
    debug_assert!(self.can_append_at_line_offset(line_offset));
    let mappings = map.mappings();
    let decoder = MappingsDecoder::new(mappings);
    let Some(source_offset) = uniform_index_offset(source_remap) else {
      // Source deduplication can make adjacent original positions identical.
      decoder.for_each(|mut mapping| {
        mapping.generated_line += line_offset;
        if let Some(original) = &mut mapping.original {
          original.source_index = source_remap[original.source_index as usize];
          if let Some(index) = &mut original.name_index {
            *index = name_remap[*index as usize];
          }
        }
        self.encode(&mapping);
      });
      return;
    };

    let (mut first, suffix_start) = decoder.decode_first_segment();
    first.generated_line += line_offset;
    let original = first
      .original
      .as_mut()
      .expect("full maps start with an original location");
    original.source_index += source_offset;
    let local_name_index = original.name_index;
    original.name_index = local_name_index.map(|index| name_remap[index as usize]);
    self.encode_segment(&first);

    let bytes = mappings.as_bytes();
    let suffix = &bytes[suffix_start..];
    match child.first_name_offset {
      Some(_) if uniform_index_offset(name_remap).is_none() => {
        self.append_with_remapped_names(suffix, local_name_index.unwrap_or_default(), name_remap);
      }
      Some(offset) if offset.get() >= suffix_start => {
        // The first name can occur long after the first segment.
        self
          .mappings
          .extend_from_slice(&bytes[suffix_start..offset.get()]);
        let (index, rest) = decode_first_name_index(&bytes[offset.get()..]);
        self.encode_name(name_remap[index as usize]);
        self.mappings.extend_from_slice(rest);
      }
      // No names, or the first name was already relocated by encode_segment.
      _ => self.mappings.extend_from_slice(suffix),
    }

    self.state = FullEncoderState {
      generated_line: line_offset + child.generated_line,
      source_index: source_offset + child.source_index,
      first_name_offset: self.state.first_name_offset,
      // Unnamed children leave the parent's name delta base unchanged.
      name_index: if child.first_name_offset.is_some() {
        name_remap[child.name_index as usize]
      } else {
        self.state.name_index
      },
      ..*child
    };
  }

  fn append_with_remapped_names(
    &mut self,
    suffix: &[u8],
    initial_name_index: u32,
    name_remap: &[u32],
  ) {
    let mut copy_from = 0;
    visit_name_indices(suffix, initial_name_index, |field, index| {
      self
        .mappings
        .extend_from_slice(&suffix[copy_from..field.start]);
      self.encode_name(name_remap[index as usize]);
      copy_from = field.end;
    });
    self.mappings.extend_from_slice(&suffix[copy_from..]);
  }

  #[inline(always)]
  fn encode_name(&mut self, index: u32) {
    self.state.record_first_name(self.mappings.len());
    encode_vlq(index, self.state.name_index, |byte| {
      self.mappings.push(byte)
    });
    self.state.name_index = index;
  }

  pub fn new() -> Self {
    Self {
      state: FullEncoderState {
        generated_line: 1,
        generated_column: 0,
        original_line: 1,
        original_column: 0,
        source_index: 0,
        name_index: 0,
        active_mapping: false,
        active_name: false,
        first_name_offset: None,
      },
      mappings: Vec::with_capacity(INITIAL_MAPPINGS_CAPACITY),
    }
  }

  #[inline(always)]
  fn encode(&mut self, mapping: &Mapping) {
    if self.state.active_mapping && self.state.generated_line == mapping.generated_line {
      // A mapping is still active
      if mapping.original.as_ref().is_some_and(|original| {
        original.source_index == self.state.source_index
          && original.original_line == self.state.original_line
          && original.original_column == self.state.original_column
          && !self.state.active_name
          && original.name_index.is_none()
      }) {
        // avoid repeating the same original mapping
        return;
      }
      if mapping.original.is_none() && mapping.generated_column == self.state.generated_column {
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
    let state = &mut self.state;
    let write_comma = if state.generated_line < mapping.generated_line {
      let count = (mapping.generated_line - state.generated_line) as usize;
      let new_len = self.mappings.len() + count;
      self.mappings.resize(new_len, b';');
      state.generated_line = mapping.generated_line;
      state.generated_column = 0;
      false
    } else {
      !self.mappings.is_empty()
    };

    self.mappings.reserve(MAX_FULL_SEGMENT_BYTES);
    let base_len = self.mappings.len();
    let spare = &mut self.mappings.spare_capacity_mut()[..MAX_FULL_SEGMENT_BYTES];
    let mut pos = 0;
    if write_comma {
      spare[pos].write(b',');
      pos += 1;
    }

    pos = encode_vlq_into(spare, pos, mapping.generated_column, state.generated_column);
    state.generated_column = mapping.generated_column;

    if let Some(original) = &mapping.original {
      state.active_mapping = true;
      pos = encode_original_field(spare, pos, original.source_index, &mut state.source_index);
      pos = encode_original_field(spare, pos, original.original_line, &mut state.original_line);
      pos = encode_original_field(
        spare,
        pos,
        original.original_column,
        &mut state.original_column,
      );
      if let Some(name_index) = original.name_index {
        state.record_first_name(base_len + pos);
        pos = encode_vlq_into(spare, pos, name_index, state.name_index);
        state.name_index = name_index;
        state.active_name = true;
      } else {
        state.active_name = false;
      }
    } else {
      state.active_mapping = false;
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
    let mut mappings = map.decoded_mappings();
    // A shared line or non-uniform source offsets need the usual per-line rules.
    let Some(base) =
      uniform_index_offset(source_indices).filter(|_| self.last_written_line <= line_offset)
    else {
      for mut mapping in mappings {
        mapping.generated_line += line_offset;
        if let Some(original) = &mut mapping.original {
          original.source_index = source_indices[original.source_index as usize];
        }
        self.encode(&mapping);
      }
      return;
    };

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
