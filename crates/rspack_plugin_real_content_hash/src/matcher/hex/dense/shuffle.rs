use std::simd::{Select, cmp::SimdPartialEq};

use super::{Bytes, Pairs};

pub(super) struct PairFilter {
  offset: usize,
  low: Bytes,
  high: Bytes,
}

impl PairFilter {
  pub(super) fn new(offset: usize, rows: &Pairs) -> Self {
    Self {
      offset,
      low: Bytes::from_array(rows.map(|row| row as u8)),
      high: Bytes::from_array(rows.map(|row| (row >> 8) as u8)),
    }
  }

  pub(super) fn is_selective(&self) -> bool {
    true
  }

  pub(super) fn allows_repeated_byte(&self, _byte: u8) -> bool {
    // The pair lookup already checked the relationship between both bytes.
    true
  }

  pub(super) fn candidates(&self, bytes: &[u8]) -> u16 {
    const BIT: Bytes =
      Bytes::from_array([1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128]);
    let first = digits(Bytes::from_slice(&bytes[self.offset..]));
    let second = digits(Bytes::from_slice(&bytes[self.offset + 1..]));
    let low = self.low.swizzle_dyn(first);
    let high = self.high.swizzle_dyn(first);
    let row = (second & Bytes::splat(8))
      .simd_eq(Bytes::splat(0))
      .select(low, high);
    (row & BIT.swizzle_dyn(second))
      .simd_ne(Bytes::splat(0))
      .to_bitmask() as u16
  }
}

// Exact verification rejects non-hex bytes. The lookup only needs to map
// ASCII lowercase hex bytes to their correct digits.
fn digits(bytes: Bytes) -> Bytes {
  (bytes & Bytes::splat(15)) + (bytes >> Bytes::splat(6)) * Bytes::splat(9)
}
