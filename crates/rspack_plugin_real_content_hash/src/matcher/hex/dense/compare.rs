use std::simd::cmp::SimdPartialEq;

use super::{Bytes, Pairs, hex_digit, repeated};

/// Check each position separately when SIMD byte shuffles are unavailable.
pub(super) struct PairFilter {
  offset: usize,
  first: Option<[u8; 3]>,
  second: Option<[u8; 3]>,
  repeated: u16,
}

impl PairFilter {
  pub(super) fn new(offset: usize, rows: &Pairs) -> Self {
    let mut first = 0;
    let mut second = 0;
    for (digit, &row) in rows.iter().enumerate() {
      if row != 0 {
        first |= 1 << digit;
        second |= row;
      }
    }
    Self {
      offset,
      first: narrow_set(first),
      second: narrow_set(second),
      repeated: repeated(rows),
    }
  }

  pub(super) fn is_selective(&self) -> bool {
    self.first.is_some() || self.second.is_some()
  }

  pub(super) fn allows_repeated_byte(&self, byte: u8) -> bool {
    // At least one byte comparison has established that this is ASCII hex.
    self.repeated & (1 << hex_digit(byte)) != 0
  }

  pub(super) fn candidates(&self, bytes: &[u8]) -> u16 {
    let first = self
      .first
      .map_or(u16::MAX, |values| compare(&bytes[self.offset..], values));
    first
      & self.second.map_or(u16::MAX, |values| {
        compare(&bytes[self.offset + 1..], values)
      })
  }
}

fn narrow_set(mask: u16) -> Option<[u8; 3]> {
  if mask.count_ones() > 3 {
    return None;
  }
  let mut bytes = b"0123456789abcdef"
    .iter()
    .copied()
    .enumerate()
    .filter_map(|(digit, byte)| (mask & (1 << digit) != 0).then_some(byte));
  let first = bytes.next()?;
  Some([
    first,
    bytes.next().unwrap_or(first),
    bytes.next().unwrap_or(first),
  ])
}

fn compare(bytes: &[u8], [a, b, c]: [u8; 3]) -> u16 {
  let bytes = Bytes::from_slice(bytes);
  (bytes.simd_eq(Bytes::splat(a)) | bytes.simd_eq(Bytes::splat(b)) | bytes.simd_eq(Bytes::splat(c)))
    .to_bitmask() as u16
}
