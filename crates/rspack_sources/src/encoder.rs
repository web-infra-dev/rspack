use crate::Mapping;

const B64_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
// Covers common short mappings while keeping empty/no-map encoders cheap.
const INITIAL_MAPPINGS_CAPACITY: usize = 512;

#[inline(always)]
pub fn encode_vlq(out: &mut Vec<u8>, a: u32, b: u32) {
  if a == b {
    out.push(b'A');
    return;
  }

  let mut num = if a >= b {
    (a - b) << 1
  } else {
    ((b - a) << 1) + 1
  };

  if num < 0b100000 {
    out.push(B64_CHARS[num as usize]);
    return;
  }

  loop {
    let mut digit = num & 0b11111;
    num >>= 5;
    if num > 0 {
      digit |= 1 << 5;
    }
    out.push(B64_CHARS[digit as usize]);
    if num == 0 {
      break;
    }
  }
}

pub(crate) struct MappingsEncoder {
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

impl MappingsEncoder {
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

impl MappingsEncoder {
  #[inline(always)]
  pub(crate) fn encode(&mut self, mapping: &Mapping) {
    if self.active_mapping && self.current_line == mapping.generated_line {
      // A mapping is still active
      if mapping.has_original()
        && mapping.source_index == self.current_source_index
        && mapping.original_line == self.current_original_line
        && mapping.original_column == self.current_original_column
        && !self.active_name
        && mapping.name_index == Mapping::INVALID_INDEX
      {
        // avoid repeating the same original mapping
        return;
      }
      if !mapping.has_original() && mapping.generated_column == self.current_column {
        // avoid shadowing the active mapping with a generated-only mapping
        // at the same position, consumers would resolve it to nothing
        return;
      }
    } else {
      // No mapping is active
      if !mapping.has_original() {
        // avoid writing unnecessary generated mappings
        return;
      }
    }

    self.encode_segment(mapping);
  }

  #[inline]
  pub(crate) fn encode_segment(&mut self, mapping: &Mapping) {
    if self.current_line < mapping.generated_line {
      let count = (mapping.generated_line - self.current_line) as usize;
      self.mappings.extend(std::iter::repeat_n(b';', count));
      self.current_line = mapping.generated_line;
      self.current_column = 0;
      self.initial = false;
    } else if self.initial {
      self.initial = false;
    } else {
      self.mappings.push(b',');
    }

    encode_vlq(
      &mut self.mappings,
      mapping.generated_column,
      self.current_column,
    );
    self.current_column = mapping.generated_column;
    if mapping.has_original() {
      self.active_mapping = true;
      if mapping.source_index == self.current_source_index {
        self.mappings.push(b'A');
      } else {
        encode_vlq(
          &mut self.mappings,
          mapping.source_index,
          self.current_source_index,
        );
        self.current_source_index = mapping.source_index;
      }
      if mapping.original_line == self.current_original_line {
        self.mappings.push(b'A');
      } else {
        encode_vlq(
          &mut self.mappings,
          mapping.original_line,
          self.current_original_line,
        );
        self.current_original_line = mapping.original_line;
      }
      if mapping.original_column == self.current_original_column {
        self.mappings.push(b'A');
      } else {
        encode_vlq(
          &mut self.mappings,
          mapping.original_column,
          self.current_original_column,
        );
        self.current_original_column = mapping.original_column;
      }
      if mapping.name_index != Mapping::INVALID_INDEX {
        encode_vlq(
          &mut self.mappings,
          mapping.name_index,
          self.current_name_index,
        );
        self.current_name_index = mapping.name_index;
        self.active_name = true;
      } else {
        self.active_name = false;
      }
    } else {
      self.active_mapping = false;
    }
  }

  pub(crate) fn hash_output(&mut self, state: &mut impl std::hash::Hasher) {
    state.write(&self.mappings);
    self.mappings.clear();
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
