mod dense;
mod shift;

use std::{ops::Range, sync::OnceLock};

use aho_corasick::{
  MatchKind,
  automaton::{Automaton, Candidate, Prefilter},
  nfa::noncontiguous::NFA,
  packed,
};
use rspack_util::streaming_matcher::LiteralMatch;
use rustc_hash::FxHashMap;

use self::{dense::DenseFilter, shift::ShiftTable};
use super::{hex_mask, is_lower_hex};

// Visit widths in descending order to select the longest exact match
// at each candidate start.
const HEX_LENGTHS: [usize; 4] = [16, 10, 8, 6];

pub(super) struct HexMatcher {
  ids: FxHashMap<u128, (usize, usize)>,
  active_buckets: [bool; HEX_LENGTHS.len()],
  longest_bucket: usize,
  shortest_bucket: usize,
  shifts: OnceLock<ShiftTable>,
}

pub(super) struct HexPrefilter {
  bytes: Prefilter,
  dense: OnceLock<DenseFilter>,
}

impl HexMatcher {
  pub(super) fn new(patterns: &[&str]) -> Option<(Self, Option<HexPrefilter>)> {
    let mut active_buckets = [false; HEX_LENGTHS.len()];
    let mut masks = Vec::with_capacity(patterns.len());
    for pattern in patterns {
      let bucket = HEX_LENGTHS.iter().position(|&len| len == pattern.len())?;
      masks.push(hex_byte_set(pattern)?);
      active_buckets[bucket] = true;
    }
    let longest_bucket = active_buckets.iter().position(|&active| active)?;
    let shortest_bucket = active_buckets.iter().rposition(|&active| active)?;
    // Construct the prefilter only when a byte or packed prefilter is possible.
    // The NFA is needed to select the prefilter; searching uses HexMatcher.
    let prefilter = if can_cover_with_three_bytes(&masks)
      || packed::Config::new()
        .match_kind(packed::MatchKind::LeftmostLongest)
        .builder()
        .extend(patterns.iter().copied())
        .build()
        .is_some()
    {
      NFA::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .build(patterns)
        .expect("Invalid patterns")
        .prefilter()
        .cloned()
        .map(|bytes| HexPrefilter {
          bytes,
          dense: OnceLock::new(),
        })
    } else {
      None
    };
    let mut ids = FxHashMap::with_capacity_and_hasher(patterns.len(), Default::default());
    for (index, pattern) in patterns.iter().enumerate() {
      let bucket = HEX_LENGTHS
        .iter()
        .position(|&len| len == pattern.len())
        .expect("hex hash length was checked");
      ids
        .entry(hash_key(pattern.as_bytes()))
        .or_insert((index, bucket));
    }
    Some((
      Self {
        ids,
        active_buckets,
        longest_bucket,
        shortest_bucket,
        shifts: OnceLock::new(),
      },
      prefilter,
    ))
  }

  pub(super) fn max_pattern_len(&self) -> usize {
    HEX_LENGTHS[self.longest_bucket]
  }

  fn find_at(
    &self,
    haystack: &[u8],
    start: usize,
    may_match: impl Fn(usize) -> bool,
  ) -> Option<LiteralMatch> {
    for (bucket, &length) in HEX_LENGTHS.iter().enumerate() {
      if !may_match(bucket) || !self.active_buckets[bucket] {
        continue;
      }
      let end = start + length;
      if let Some(window) = haystack.get(start..end)
        && let Some(&(pattern, pattern_bucket)) = self.ids.get(&hash_key(window))
        // A wider window can contain the zero padding of a shorter key.
        && pattern_bucket == bucket
      {
        return Some(LiteralMatch {
          pattern,
          start,
          end,
        });
      }
    }
    None
  }

  #[cold]
  #[inline(never)]
  fn scan_dense_block(
    &self,
    patterns: &[&str],
    haystack: &[u8],
    starts: Range<usize>,
    on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> bool {
    self
      .shifts
      .get_or_init(|| ShiftTable::new(patterns, HEX_LENGTHS[self.shortest_bucket]))
      .find_matches(
        haystack,
        starts,
        |from| self.find_at(haystack, from, |_| true),
        on_match,
      )
  }

  pub(super) fn find_matches(
    &self,
    patterns: &[&str],
    haystack: &[u8],
    start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    const LANES: usize = 16;
    let shortest_len = HEX_LENGTHS[self.shortest_bucket];
    let (blocks, _) = haystack[start..].as_chunks::<LANES>();
    let mut next_start = start;
    let mut block_start = start;
    if let Some((first, rest)) = blocks.split_first() {
      let mut low = hex_mask(first);
      let mut dense_blocks = 0;
      for block in rest {
        let high = hex_mask(block);
        // The second block supplies look-ahead for windows crossing the boundary.
        let block_mask = low | (high << LANES);
        let pairs = block_mask & (block_mask >> 1);
        let fours = pairs & (pairs >> 2);
        // Skip blocks without a run as long as the shortest supported hash.
        let sixes = (fours & (pairs >> 4)) as u16;
        let first_start = block_start;
        block_start += LANES;
        low = high;
        if sixes == 0 {
          dense_blocks = 0;
          continue;
        }
        let eights = fours & (fours >> 4);
        let masks = [
          (eights & (eights >> 8)) as u16,
          (eights & (pairs >> 8)) as u16,
          eights as u16,
          sixes,
        ];
        let mut candidates = masks[self.shortest_bucket];
        if candidates == 0 {
          dense_blocks = 0;
          continue;
        }

        // Use shifts to skip impossible starts inside dense blocks. Later
        // sparse blocks can still benefit from the SIMD filter.
        if candidates.count_ones() > 8 {
          dense_blocks += 1;
          if dense_blocks >= 4 {
            if !self.scan_dense_block(
              patterns,
              haystack,
              first_start.max(next_start)..block_start,
              |found| {
                next_start = found.end;
                on_match(found)
              },
            ) {
              return;
            }
            continue;
          }
        } else {
          dense_blocks = 0;
        }
        while candidates != 0 {
          let lane = candidates.trailing_zeros();
          let from = first_start + lane as usize;
          candidates &= candidates - 1;
          if from >= next_start
            && let Some(found) =
              self.find_at(haystack, from, |bucket| masks[bucket] & (1 << lane) != 0)
          {
            next_start = found.end;
            if !on_match(found) {
              return;
            }
          }
        }
      }
    }
    let tail = block_start.max(next_start);
    for (offset, window) in haystack[tail..].windows(shortest_len).enumerate() {
      let from = tail + offset;
      if from >= next_start
        && window.iter().copied().all(is_lower_hex)
        && let Some(found) = self.find_at(haystack, from, |_| true)
      {
        next_start = found.end;
        if !on_match(found) {
          return;
        }
      }
    }
  }

  #[inline(never)]
  pub(super) fn find_prefiltered_matches(
    &self,
    prefilter: &HexPrefilter,
    patterns: &[&str],
    haystack: &[u8],
    mut start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    // Verify a batch of starts after a byte hit to amortize the prefilter
    // when its bytes occur frequently.
    const VERIFY_BYTES_AFTER_HIT: usize = 512;
    let shortest_len = HEX_LENGTHS[self.shortest_bucket];
    let lookahead = self.max_pattern_len() - 1;
    let possible_starts = haystack.len().saturating_sub(shortest_len - 1);
    while start < possible_starts {
      match prefilter
        .bytes
        .find_in(haystack, (start..haystack.len()).into())
      {
        Candidate::None => return,
        Candidate::Match(found) => {
          start = found.end();
          if !on_match(LiteralMatch {
            pattern: found.pattern().as_usize(),
            start: found.start(),
            end: found.end(),
          }) {
            return;
          }
        }
        Candidate::PossibleStartOfMatch(from) => {
          let end = from + VERIFY_BYTES_AFTER_HIT;
          // The byte prefilter makes little progress in long hex runs. Use
          // position-specific pairs to reject candidates a block at a time.
          let dense_end = end.min(possible_starts);
          if from - start < 32
            && dense_end.saturating_sub(from) >= 16
            && haystack[from..]
              .first_chunk::<16>()
              .is_some_and(|block| hex_mask(block) == 0xffff)
          {
            let dense = prefilter
              .dense
              .get_or_init(|| DenseFilter::new(patterns, shortest_len, lookahead));
            if dense.is_selective() {
              let Some(next_start) = dense.find_matches(
                haystack,
                from..dense_end,
                |from| self.find_at(haystack, from, |_| true),
                &mut on_match,
              ) else {
                return;
              };
              start = next_start;
              continue;
            }
          }
          let scan_end = end + lookahead;
          if scan_end >= haystack.len() {
            self.find_matches(patterns, haystack, from, on_match);
            return;
          }
          let mut next_start = end;
          let mut keep_scanning = true;
          self.find_matches(patterns, &haystack[..scan_end], from, |found| {
            // Only starts before end have enough look-ahead for every width.
            if found.start >= end {
              return false;
            }
            next_start = next_start.max(found.end);
            keep_scanning = on_match(found);
            keep_scanning
          });
          if !keep_scanning {
            return;
          }
          start = next_start;
        }
      }
    }
  }
}

fn hex_byte_set(pattern: &str) -> Option<u16> {
  let mut mask = 0;
  for byte in pattern.bytes() {
    let index = match byte {
      b'0'..=b'9' => byte - b'0',
      b'a'..=b'f' => byte - b'a' + 10,
      _ => return None,
    };
    mask |= 1 << index;
  }
  Some(mask)
}

fn can_cover_with_three_bytes(pattern_masks: &[u16]) -> bool {
  for first in 0..15 {
    for second in first + 1..16 {
      let pair = (1 << first) | (1 << second);
      // A third byte must be present in every pattern missed by the pair.
      let mut third = u16::MAX;
      for &mask in pattern_masks.iter().filter(|&&mask| mask & pair == 0) {
        third &= mask;
        if third == 0 {
          break;
        }
      }
      if third != 0 {
        return true;
      }
    }
  }
  false
}

fn hash_key(bytes: &[u8]) -> u128 {
  match bytes.len() {
    6 => {
      let [a, b, c, d, e, f] = *bytes.first_chunk::<6>().expect("6-byte hash");
      u64::from_ne_bytes([a, b, c, d, e, f, 0, 0]).into()
    }
    8 => u64::from_ne_bytes(bytes.try_into().expect("8-byte hash")).into(),
    10 => {
      let mut key = [0; 16];
      key[..10].copy_from_slice(bytes);
      u128::from_ne_bytes(key)
    }
    16 => u128::from_ne_bytes(bytes.try_into().expect("16-byte hash")),
    _ => unreachable!("unsupported hex hash length"),
  }
}
