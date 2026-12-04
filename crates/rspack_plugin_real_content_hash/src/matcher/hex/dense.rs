use std::{ops::Range, simd::Simd};

#[cfg(any(
  all(target_arch = "aarch64", target_feature = "neon"),
  target_feature = "ssse3"
))]
#[path = "dense/shuffle.rs"]
mod pair;
#[cfg(not(any(
  all(target_arch = "aarch64", target_feature = "neon"),
  target_feature = "ssse3"
)))]
#[path = "dense/compare.rs"]
mod pair;

use rspack_util::streaming_matcher::LiteralMatch;

use self::pair::PairFilter;
use super::HEX_LENGTHS;

const LANES: usize = 16;
type Bytes = Simd<u8, LANES>;
type Pairs = [u16; 16];

/// Filter candidate starts with two pairs of bytes at fixed offsets.
pub(super) struct DenseFilter {
  first: PairFilter,
  second: PairFilter,
  lookahead: usize,
}

impl DenseFilter {
  pub(super) fn new(patterns: &[&str], min_len: usize, lookahead: usize) -> Self {
    let mut pairs_by_offset = [[0; 16]; HEX_LENGTHS[0] - 1];
    let pairs_by_offset = &mut pairs_by_offset[..min_len - 1];
    for pattern in patterns {
      for (rows, pair) in pairs_by_offset
        .iter_mut()
        .zip(pattern.as_bytes().windows(2))
      {
        let first = usize::from(hex_digit(pair[0]));
        let second = hex_digit(pair[1]);
        rows[first] |= 1 << second;
      }
    }

    let (first_offset, first_pairs) = pairs_by_offset
      .iter()
      .enumerate()
      .min_by_key(|(_, rows)| pair_count(rows))
      .expect("hex hashes have at least two bytes");
    let repeated_bytes = repeated(first_pairs);
    let (second_offset, second_pairs) = pairs_by_offset
      .iter()
      .enumerate()
      .filter(|(offset, _)| *offset != first_offset)
      // Prefer a second pair that rejects repeated bytes missed by the first.
      .min_by_key(|(_, rows)| {
        (
          (repeated(rows) & repeated_bytes).count_ones(),
          pair_count(rows),
        )
      })
      .expect("hex hashes have at least three bytes");
    Self {
      first: PairFilter::new(first_offset, first_pairs),
      second: PairFilter::new(second_offset, second_pairs),
      lookahead,
    }
  }

  pub(super) fn is_selective(&self) -> bool {
    self.first.is_selective() || self.second.is_selective()
  }

  /// Scan at least one block of starts with enough look-ahead for either pair.
  pub(super) fn find_matches(
    &self,
    haystack: &[u8],
    starts: Range<usize>,
    find_at: impl Fn(usize) -> Option<LiteralMatch>,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> Option<usize> {
    let mut next_start = starts.start;
    let last_block = starts.end - LANES;
    // A final overlapping block covers the partial tail with the same filter.
    let blocks = (starts.start..last_block)
      .step_by(LANES)
      .chain(std::iter::once(last_block));
    for block in blocks {
      let bytes = &haystack[block..];
      let first = self.first.candidates(bytes);
      if first == 0 {
        continue;
      }
      let candidates = first & self.second.candidates(bytes);
      // Every window in a repeated run is identical through the longest hash.
      if candidates == u16::MAX
        && let Some(end) = bytes.get(self.lookahead..self.lookahead + LANES)
        && bytes[..LANES] == [bytes[0]; LANES]
        && end == [bytes[0]; LANES]
      {
        if self.first.allows_repeated_byte(bytes[0])
          && self.second.allows_repeated_byte(bytes[0])
          && let Some(found) = find_at(block)
        {
          let length = found.end - found.start;
          for from in (block.max(next_start)..block + LANES).step_by(length) {
            next_start = from + length;
            if !on_match(LiteralMatch {
              pattern: found.pattern,
              start: from,
              end: next_start,
            }) {
              return None;
            }
          }
        }
        continue;
      }
      let starts_after =
        |start: usize| (u32::from(u16::MAX) << start.saturating_sub(block).min(LANES)) as u16;
      let mut candidates = candidates & starts_after(next_start);
      while candidates != 0 {
        let from = block + candidates.trailing_zeros() as usize;
        if let Some(found) = find_at(from) {
          next_start = found.end;
          candidates &= starts_after(next_start);
          if !on_match(found) {
            return None;
          }
        } else {
          candidates &= candidates - 1;
        }
      }
    }
    Some(starts.end.max(next_start))
  }
}

fn hex_digit(byte: u8) -> u8 {
  (byte & 15) + (byte >> 6) * 9
}

fn pair_count(rows: &Pairs) -> u32 {
  rows.iter().map(|row| row.count_ones()).sum()
}

fn repeated(rows: &Pairs) -> u16 {
  rows
    .iter()
    .enumerate()
    .fold(0, |mask, (digit, row)| mask | (row & (1 << digit)))
}
