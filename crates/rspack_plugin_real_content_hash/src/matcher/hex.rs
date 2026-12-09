mod shift;

use std::{ops::Range, sync::OnceLock};

use aho_corasick::{AhoCorasick, packed};
use rspack_util::streaming_matcher::LiteralMatch;
use rustc_hash::FxHashMap;

use self::shift::ShiftTable;
use super::{build_aho, can_build_dfa, find_aho_matches, hex_mask, is_lower_hex};

// Visit widths in descending order to select the longest exact match
// at each candidate start.
const HEX_LENGTHS: [usize; 4] = [16, 10, 8, 6];

pub(super) struct HexMatcher {
  ids: FxHashMap<u128, (usize, usize)>,
  active_buckets: [bool; HEX_LENGTHS.len()],
  longest_bucket: usize,
  shortest_bucket: usize,
  shifts: OnceLock<ShiftTable>,
  aho: OnceLock<AhoCorasick>,
}

pub(super) enum HexScan {
  Complete,
  Stopped,
  StalledAt(usize),
}

pub(super) struct HexWidths([bool; HEX_LENGTHS.len()]);

impl HexWidths {
  pub(super) fn select(patterns: &[&str]) -> Option<(Self, bool)> {
    let mut active_buckets = [false; HEX_LENGTHS.len()];
    let mut masks = Vec::with_capacity(patterns.len());
    for pattern in patterns {
      let bucket = HEX_LENGTHS.iter().position(|&len| len == pattern.len())?;
      masks.push(hex_byte_set(pattern)?);
      active_buckets[bucket] = true;
    }

    let may_have_prefilter = can_cover_with_three_bytes(&masks)
      || packed::Config::new()
        .match_kind(packed::MatchKind::LeftmostLongest)
        .builder()
        .extend(patterns.iter().copied())
        .build()
        .is_some();
    Some((Self(active_buckets), may_have_prefilter))
  }
}

impl HexMatcher {
  pub(super) fn new(patterns: &[&str], widths: &HexWidths) -> Self {
    let active_buckets = widths.0;
    let longest_bucket = active_buckets
      .iter()
      .position(|&active| active)
      .expect("Nonempty dictionary");
    let shortest_bucket = active_buckets
      .iter()
      .rposition(|&active| active)
      .expect("Nonempty dictionary");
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
    Self {
      ids,
      active_buckets,
      longest_bucket,
      shortest_bucket,
      shifts: OnceLock::new(),
      aho: OnceLock::new(),
    }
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
    unproductive_steps: &mut usize,
    on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> HexScan {
    self
      .shifts
      .get_or_init(|| ShiftTable::new(patterns, HEX_LENGTHS[self.shortest_bucket]))
      .find_matches(
        haystack,
        starts,
        unproductive_steps,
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
    if let HexScan::StalledAt(from) = self.scan(patterns, haystack, start, &mut on_match)
      && haystack.len() - from >= HEX_LENGTHS[self.shortest_bucket]
    {
      // Reuse the fallback dictionary without changing the path for other inputs.
      let aho = self
        .aho
        .get_or_init(|| build_aho(patterns, can_build_dfa(patterns)));
      find_aho_matches(aho, haystack, from, on_match);
    }
  }

  pub(super) fn scan(
    &self,
    patterns: &[&str],
    haystack: &[u8],
    start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> HexScan {
    const LANES: usize = 16;
    const DENSE_BLOCKS_BEFORE_SHIFT: usize = 4;
    let shortest_len = HEX_LENGTHS[self.shortest_bucket];
    let (blocks, _) = haystack[start..].as_chunks::<LANES>();
    let mut next_start = start;
    let mut block_start = start;
    if let Some((first, rest)) = blocks.split_first() {
      let mut low = hex_mask(first);
      let mut dense_blocks = 0;
      let mut unproductive_steps = 0;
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

        // After a few dense blocks, try shifts to skip impossible starts.
        if candidates.count_ones() > 8 {
          dense_blocks += 1;
          if dense_blocks >= DENSE_BLOCKS_BEFORE_SHIFT {
            if dense_blocks == DENSE_BLOCKS_BEFORE_SHIFT {
              unproductive_steps = 0;
            }
            match self.scan_dense_block(
              patterns,
              haystack,
              first_start.max(next_start)..block_start,
              &mut unproductive_steps,
              |found| {
                next_start = found.end;
                on_match(found)
              },
            ) {
              HexScan::Complete => continue,
              outcome => return outcome,
            }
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
              return HexScan::Stopped;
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
          return HexScan::Stopped;
        }
      }
    }
    HexScan::Complete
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
