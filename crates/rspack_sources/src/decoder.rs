use crate::{Mapping, OriginalLocation};

// Signed table encoding lets a single unsigned `< 32` check distinguish
// single-byte VLQ values (0..=31) from continuation sextets (32..=63) and
// delimiters/invalid bytes (< 0).
const ERR: i8 = -1;
const COM: i8 = -2; // ','
const SEM: i8 = -3; // ';'

const DATA_MASK: i8 = 0x1f;

#[rustfmt::skip]
const B64: [i8; 256] = [
//  0    1    2    3    4    5    6    7    8    9    A    B    C    D    E    F    //
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // 0
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // 1
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  62, COM, ERR, ERR,  63,  // 2
    52,  53,  54,  55,  56,  57,  58,  59,  60,  61, ERR, SEM, ERR, ERR, ERR, ERR,  // 3
   ERR,   0,   1,   2,   3,   4,   5,   6,   7,   8,   9,  10,  11,  12,  13,  14,  // 4
    15,  16,  17,  18,  19,  20,  21,  22,  23,  24,  25, ERR, ERR, ERR, ERR, ERR,  // 5
   ERR,  26,  27,  28,  29,  30,  31,  32,  33,  34,  35,  36,  37,  38,  39,  40,  // 6
    41,  42,  43,  44,  45,  46,  47,  48,  49,  50,  51, ERR, ERR, ERR, ERR, ERR,  // 7
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // 8
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // 9
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // A
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // B
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // C
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // D
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // E
   ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR, ERR,  // F
];

// Pre-decoded sign-magnitude deltas for single-byte VLQ sextets (0..=31).
const VLQ_1BYTE: [u32; 32] = [
  0,
  0,
  1,
  (-1i32) as u32,
  2,
  (-2i32) as u32,
  3,
  (-3i32) as u32,
  4,
  (-4i32) as u32,
  5,
  (-5i32) as u32,
  6,
  (-6i32) as u32,
  7,
  (-7i32) as u32,
  8,
  (-8i32) as u32,
  9,
  (-9i32) as u32,
  10,
  (-10i32) as u32,
  11,
  (-11i32) as u32,
  12,
  (-12i32) as u32,
  13,
  (-13i32) as u32,
  14,
  (-14i32) as u32,
  15,
  (-15i32) as u32,
];

#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub(crate) struct MappingsDecoder<'a> {
  #[cfg_attr(allocative, allocative(skip))]
  bytes: &'a [u8],
  current_data: [u32; 5],
  generated_line: u32,
}

impl<'a> MappingsDecoder<'a> {
  pub fn new(mappings: &'a str) -> Self {
    Self {
      bytes: mappings.as_bytes(),
      current_data: [0u32, 0u32, 1u32, 0u32, 0u32],
      generated_line: 1,
    }
  }
}

/// Result of decoding one VLQ token or segment delimiter.
enum VlqStep {
  Value(u32),
  Comma,
  Semicolon,
  Eof,
}

/// Slow path for 3+ byte VLQs or malformed continuation bytes followed by a delimiter/EOF.
#[cold]
#[inline(never)]
#[allow(unsafe_code)]
fn decode_vlq_multibyte_slow(bytes: &[u8], idx: &mut usize, first: i8) -> VlqStep {
  let mut acc = i64::from(first & DATA_MASK);
  let mut shift = 5u32;
  let len = bytes.len();
  while *idx < len {
    // SAFETY: `*idx < len` guarantees the read is in bounds.
    let byte = unsafe { *bytes.get_unchecked(*idx) };
    *idx += 1;
    // SAFETY: `B64` has 256 entries, covering all `u8` values.
    let value = unsafe { *B64.get_unchecked(byte as usize) };
    if (value as u8) < 32 {
      let combined = acc | i64::from(value).wrapping_shl(shift);
      let mag = combined >> 1;
      let delta = if (combined & 1) != 0 { -mag } else { mag };
      return VlqStep::Value(delta as u32);
    }
    if value >= 32 {
      acc |= i64::from(value & DATA_MASK).wrapping_shl(shift);
      shift = shift.wrapping_add(5);
    } else if value == COM {
      return VlqStep::Comma;
    } else if value == SEM {
      return VlqStep::Semicolon;
    }
    // ERR is ignored, matching the original decoder.
  }
  VlqStep::Eof
}

#[inline(always)]
#[allow(unsafe_code)]
fn next_vlq(bytes: &[u8], idx: &mut usize) -> VlqStep {
  let len = bytes.len();
  while *idx < len {
    // SAFETY: `*idx < len` guarantees the read is in bounds.
    let byte = unsafe { *bytes.get_unchecked(*idx) };
    *idx += 1;
    // SAFETY: `B64` has 256 entries, covering all `u8` values.
    let value = unsafe { *B64.get_unchecked(byte as usize) };
    if (value as u8) < 32 {
      // Fast path: 1-byte VLQ (0..=31).
      // SAFETY: `(value as u8) < 32` guarantees `value` is in `0..32`.
      return VlqStep::Value(unsafe { *VLQ_1BYTE.get_unchecked(value as usize) });
    }
    if value >= 32 {
      // Fast path: 2-byte VLQ (deltas up to +-511).
      if *idx < len {
        // SAFETY: `*idx < len` guarantees the read is in bounds.
        let b2 = unsafe { *bytes.get_unchecked(*idx) };
        // SAFETY: `B64` has 256 entries, covering all `u8` values.
        let v2 = unsafe { *B64.get_unchecked(b2 as usize) };
        if (v2 as u8) < 32 {
          *idx += 1;
          let combined = i32::from(value & DATA_MASK) | (i32::from(v2) << 5);
          let mag = combined >> 1;
          let delta = if (combined & 1) != 0 { -mag } else { mag };
          return VlqStep::Value(delta as u32);
        }
      }
      return decode_vlq_multibyte_slow(bytes, idx, value);
    }
    if value == COM {
      return VlqStep::Comma;
    }
    if value == SEM {
      return VlqStep::Semicolon;
    }
    // ERR is ignored, matching the original decoder.
  }
  VlqStep::Eof
}

impl Iterator for MappingsDecoder<'_> {
  type Item = Mapping;

  #[inline]
  #[allow(unsafe_code)]
  fn next(&mut self) -> Option<Self::Item> {
    let bytes = self.bytes;
    let mut idx = 0usize;
    let mut d0 = self.current_data[0];
    let mut d1 = self.current_data[1];
    let mut d2 = self.current_data[2];
    let mut d3 = self.current_data[3];
    let mut d4 = self.current_data[4];
    let mut generated_line = self.generated_line;

    let result = loop {
      let d0_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => break None,
      };
      d0 = d0.wrapping_add(d0_delta);

      let d1_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma | VlqStep::Eof => {
          break Some(Mapping {
            generated_line,
            generated_column: d0,
            original: None,
          });
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: None,
          };
          generated_line += 1;
          d0 = 0;
          break Some(mapping);
        }
      };
      d1 = d1.wrapping_add(d1_delta);

      let d2_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => break None,
      };
      d2 = d2.wrapping_add(d2_delta);

      let d3_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => break None,
      };
      d3 = d3.wrapping_add(d3_delta);

      let d4_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma | VlqStep::Eof => {
          break Some(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: None,
            }),
          });
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: None,
            }),
          };
          generated_line += 1;
          d0 = 0;
          break Some(mapping);
        }
      };
      d4 = d4.wrapping_add(d4_delta);

      match next_vlq(bytes, &mut idx) {
        VlqStep::Comma | VlqStep::Eof => {
          break Some(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: Some(d4),
            }),
          });
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: Some(d4),
            }),
          };
          generated_line += 1;
          d0 = 0;
          break Some(mapping);
        }
        VlqStep::Value(_) => loop {
          match next_vlq(bytes, &mut idx) {
            VlqStep::Value(_) => {}
            VlqStep::Comma => break,
            VlqStep::Semicolon => {
              generated_line += 1;
              d0 = 0;
              break;
            }
            VlqStep::Eof => {
              self.bytes = &[];
              self.current_data = [d0, d1, d2, d3, d4];
              self.generated_line = generated_line;
              return None;
            }
          }
        },
      }
    };

    // SAFETY: `idx <= bytes.len()` is preserved by `next_vlq`.
    self.bytes = unsafe { bytes.get_unchecked(idx..) };
    self.current_data = [d0, d1, d2, d3, d4];
    self.generated_line = generated_line;
    result
  }

  #[inline]
  fn for_each<F>(self, mut f: F)
  where
    F: FnMut(Self::Item),
  {
    let bytes = self.bytes;
    let mut idx = 0usize;
    let mut d0 = self.current_data[0];
    let mut d1 = self.current_data[1];
    let mut d2 = self.current_data[2];
    let mut d3 = self.current_data[3];
    let mut d4 = self.current_data[4];
    let mut generated_line = self.generated_line;

    loop {
      let d0_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => return,
      };
      d0 = d0.wrapping_add(d0_delta);

      let d1_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: None,
          });
          continue;
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: None,
          };
          generated_line += 1;
          d0 = 0;
          f(mapping);
          continue;
        }
        VlqStep::Eof => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: None,
          });
          return;
        }
      };
      d1 = d1.wrapping_add(d1_delta);

      let d2_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => return,
      };
      d2 = d2.wrapping_add(d2_delta);

      let d3_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => continue,
        VlqStep::Semicolon => {
          generated_line += 1;
          d0 = 0;
          continue;
        }
        VlqStep::Eof => return,
      };
      d3 = d3.wrapping_add(d3_delta);

      let d4_delta = match next_vlq(bytes, &mut idx) {
        VlqStep::Value(v) => v,
        VlqStep::Comma => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: None,
            }),
          });
          continue;
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: None,
            }),
          };
          generated_line += 1;
          d0 = 0;
          f(mapping);
          continue;
        }
        VlqStep::Eof => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: None,
            }),
          });
          return;
        }
      };
      d4 = d4.wrapping_add(d4_delta);

      match next_vlq(bytes, &mut idx) {
        VlqStep::Comma => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: Some(d4),
            }),
          });
        }
        VlqStep::Semicolon => {
          let mapping = Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: Some(d4),
            }),
          };
          generated_line += 1;
          d0 = 0;
          f(mapping);
        }
        VlqStep::Eof => {
          f(Mapping {
            generated_line,
            generated_column: d0,
            original: Some(OriginalLocation {
              source_index: d1,
              original_line: d2,
              original_column: d3,
              name_index: Some(d4),
            }),
          });
          return;
        }
        VlqStep::Value(_) => loop {
          match next_vlq(bytes, &mut idx) {
            VlqStep::Value(_) => {}
            VlqStep::Comma => break,
            VlqStep::Semicolon => {
              generated_line += 1;
              d0 = 0;
              break;
            }
            VlqStep::Eof => return,
          }
        },
      }
    }
  }
}
