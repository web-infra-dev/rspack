use std::simd::{Simd, cmp::SimdPartialOrd};

/// Return a conservative search start for a run of eight lowercase hex digits.
// Keep the SIMD loop separate from the region search.
#[inline(never)]
pub(super) fn skip(bytes: &[u8]) -> usize {
  let (blocks, tail) = bytes.as_chunks::<16>();
  let mut mask = 0u32;
  for (i, block) in blocks.iter().enumerate() {
    let lanes = Simd::from_array(*block);
    let digits = (lanes - Simd::splat(b'0')).simd_le(Simd::splat(9));
    let letters = (lanes - Simd::splat(b'a')).simd_le(Simd::splat(5));
    // Keep the previous block so runs crossing the boundary are visible.
    mask = (mask >> 16) | (((digits | letters).to_bitmask() as u32) << 16);
    let pairs = mask & (mask >> 1);
    let fours = pairs & (pairs >> 2);
    if fours & (fours >> 4) != 0 {
      return i.saturating_sub(1) * 16;
    }
  }
  if tail.is_empty() {
    return bytes.len();
  }
  // A match may straddle the last full block and the partial tail.
  blocks.len().saturating_sub(1) * 16
}
