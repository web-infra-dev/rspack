use std::simd::{Simd, cmp::SimdPartialOrd};

/// Look for a run of lowercase hex digits as long as the shortest hash, capped at eight.
/// Stop at the first candidate and let Aho-Corasick handle the rest.
pub(super) fn skip(bytes: &[u8], min_len: usize) -> usize {
  // Short inputs leave little room to amortize the extra check.
  if bytes.len() < 256 {
    return 0;
  }
  skip_blocks(bytes, min_len, false)
}

// Map paths are often much shorter than the usual cutoff. A complete scan
// with no candidate can skip the entire field, including the last full block.
pub(super) fn skip_map(bytes: &[u8]) -> usize {
  if bytes.len() < 16 {
    // Any eight-byte run must cover the last possible starting position.
    return if bytes.len() >= 8 && bytes[bytes.len() - 8].is_ascii_hexdigit() {
      0
    } else {
      bytes.len()
    };
  }
  skip_blocks(bytes, 8, true)
}

#[inline]
fn skip_blocks(bytes: &[u8], min_len: usize, check_tail: bool) -> usize {
  fn hex_mask(block: &[u8]) -> u32 {
    let lanes = Simd::<u8, 16>::from_slice(block);
    let digits = (lanes - Simd::splat(b'0')).simd_le(Simd::splat(9));
    let letters = (lanes - Simd::splat(b'a')).simd_le(Simd::splat(5));
    ((digits | letters).to_bitmask() as u32) << 16
  }

  // Overlap two runs of four by two, one or zero bytes.
  let shift = min_len.min(8) - 4;
  let has_run = |mask: u32| {
    let pairs = mask & (mask >> 1);
    let fours = pairs & (pairs >> 2);
    fours & (fours >> shift) != 0
  };
  let (blocks, tail) = bytes.as_chunks::<16>();
  let mut mask = 0u32;
  for (i, block) in blocks.iter().enumerate() {
    // Keep the previous block so runs crossing the boundary are visible.
    mask = (mask >> 16) | hex_mask(block);
    if has_run(mask) {
      return i.saturating_sub(1) * 16;
    }
  }
  // End with an overlapping full load. Align the previous mask with it
  // so that even a one-byte tail can complete a run.
  if check_tail
    && (tail.is_empty() || !has_run((mask >> tail.len()) | hex_mask(&bytes[bytes.len() - 16..])))
  {
    return bytes.len();
  }
  (blocks.len() - 1) * 16
}
