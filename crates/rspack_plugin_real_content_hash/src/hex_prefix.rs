use std::simd::{Simd, cmp::SimdPartialOrd};

/// Look for a run of lowercase hex digits as long as the shortest hash, capped at eight.
/// Return a conservative start for the next Aho-Corasick search.
// Keep the SIMD loop separate from the region search.
#[inline(never)]
pub(super) fn skip(bytes: &[u8], min_len: usize) -> usize {
  // Overlap two runs of four by two, one or zero bytes.
  let shift = min_len.min(8) - 4;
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
    if fours & (fours >> shift) != 0 {
      return i.saturating_sub(1) * 16;
    }
  }
  if tail.is_empty() {
    return bytes.len();
  }
  // A match may straddle the last full block and the partial tail.
  blocks.len().saturating_sub(1) * 16
}
