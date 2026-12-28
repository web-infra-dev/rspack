use std::simd::{Simd, cmp::SimdPartialOrd};

/// Every match needs at least eight consecutive lowercase hex bytes.
/// Stop at the first candidate and let Aho-Corasick handle the rest.
pub(super) fn skip(bytes: &[u8]) -> usize {
  // Short inputs leave little room to amortize the extra check.
  if bytes.len() < 256 {
    return 0;
  }
  let (blocks, _) = bytes.as_chunks::<16>();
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
  // A match may straddle the last full block and the partial tail.
  blocks.len().saturating_sub(1) * 16
}
