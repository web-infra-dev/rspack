use std::simd::{Simd, cmp::SimdPartialOrd};

pub(super) fn can_skip(patterns: &[&str]) -> bool {
  if !cfg!(any(
    target_feature = "sse2",
    target_feature = "neon",
    target_feature = "simd128"
  )) {
    return false;
  }
  // Leave small dictionaries to Aho-Corasick's packed literal search.
  if patterns.len() <= 64 {
    return false;
  }

  // Aho-Corasick can also use memchr when at most three distinct bytes
  // cover every pattern. Each bit represents one of the first 128 patterns.
  // A sample can only rule out this optimization. Check length and alphabet
  // on every pattern, including those outside the sample.
  let mut coverage = [0u128; 16];
  for (i, pattern) in patterns.iter().enumerate() {
    if pattern.len() < 8 {
      return false;
    }
    let bit = 1u128.checked_shl(i as u32).unwrap_or(0);
    for byte in pattern.bytes() {
      let digit = match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => return false,
      };
      coverage[digit as usize] |= bit;
    }
  }
  let all = u128::MAX >> (128 - patterns.len().min(128));
  for (i, &a) in coverage.iter().enumerate() {
    for (j, &b) in coverage[..i].iter().enumerate() {
      if coverage[..j].iter().any(|&c| a | b | c == all) {
        return false;
      }
    }
  }
  true
}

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
