mod literal;

use std::{
  ops::Range,
  simd::{Simd, cmp::SimdPartialOrd},
  sync::OnceLock,
};

use memchr::memmem::Finder;
use rspack_util::streaming_matcher::{LiteralMatch, MatchFinder};
use rustc_hash::FxHashMap;

use self::literal::{LiteralMatcher, ShiftTable};

pub(super) struct HashMatcher<'a> {
  patterns: &'a [&'a str],
  searcher: Searcher<'a>,
}

enum Searcher<'a> {
  Single(Finder<'a>),
  Hex(HexMatcher),
  Literal(LiteralMatcher<'a>),
}

impl<'a> HashMatcher<'a> {
  pub(super) fn new(patterns: &'a [&'a str]) -> Self {
    let searcher = if let [pattern] = patterns
      && !pattern.is_empty()
    {
      Searcher::Single(Finder::new(pattern.as_bytes()))
    } else if let Some(matcher) = HexMatcher::new(patterns) {
      Searcher::Hex(matcher)
    } else {
      Searcher::Literal(LiteralMatcher::new(patterns))
    };
    Self { patterns, searcher }
  }

  pub(super) fn pattern(&self, id: usize) -> &'a str {
    self.patterns[id]
  }

  pub(super) fn replace_all_with(
    &self,
    haystack: &str,
    dst: &mut String,
    mut replace: impl FnMut(&str, &mut String),
  ) {
    let mut last = 0;
    self.find_matches(haystack.as_bytes(), 0, |found| {
      if !haystack.is_char_boundary(found.start) || !haystack.is_char_boundary(found.end) {
        return true;
      }
      dst.push_str(&haystack[last..found.start]);
      replace(self.pattern(found.pattern), dst);
      last = found.end;
      true
    });
    dst.push_str(&haystack[last..]);
  }
}

impl MatchFinder for HashMatcher<'_> {
  fn max_pattern_len(&self) -> usize {
    match &self.searcher {
      Searcher::Single(matcher) => matcher.needle().len(),
      Searcher::Hex(matcher) => HEX_LENGTHS[matcher.longest_bucket],
      Searcher::Literal(matcher) => matcher.max_pattern_len(),
    }
  }

  fn find_matches(
    &self,
    haystack: &[u8],
    start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    match &self.searcher {
      Searcher::Single(matcher) => {
        let len = matcher.needle().len();
        for position in matcher.find_iter(&haystack[start..]) {
          let position = start + position;
          if !on_match(LiteralMatch {
            pattern: 0,
            start: position,
            end: position + len,
          }) {
            break;
          }
        }
      }
      Searcher::Hex(matcher) => {
        matcher.find_matches(self.patterns, haystack, start, on_match);
      }
      Searcher::Literal(matcher) => {
        matcher.find_matches(haystack, start, on_match);
      }
    }
  }
}

// Buckets are visited in descending length to select the longest exact match
// at each candidate start.
const HEX_LENGTHS: [usize; 3] = [16, 8, 6];

struct HexMatcher {
  ids: [FxHashMap<u128, usize>; HEX_LENGTHS.len()],
  longest_bucket: usize,
  shortest_bucket: usize,
  shifts: OnceLock<ShiftTable>,
}

impl HexMatcher {
  fn new(patterns: &[&str]) -> Option<Self> {
    if !cfg!(any(
      all(target_arch = "aarch64", target_feature = "neon"),
      all(target_arch = "x86_64", target_feature = "sse2")
    )) {
      return None;
    }
    let mut counts = [0; HEX_LENGTHS.len()];
    for pattern in patterns {
      let bucket = HEX_LENGTHS.iter().position(|&len| len == pattern.len())?;
      if !pattern.bytes().all(is_lower_hex) {
        return None;
      }
      counts[bucket] += 1;
    }
    let longest_bucket = counts.iter().position(|&count| count != 0)?;
    let shortest_bucket = counts.iter().rposition(|&count| count != 0)?;
    let mut ids =
      counts.map(|count| FxHashMap::with_capacity_and_hasher(count, Default::default()));
    for (index, pattern) in patterns.iter().enumerate() {
      let bucket = HEX_LENGTHS
        .iter()
        .position(|&len| len == pattern.len())
        .expect("hex hash length was checked");
      ids[bucket]
        .entry(hash_key(pattern.as_bytes()))
        .or_insert(index);
    }
    Some(Self {
      ids,
      longest_bucket,
      shortest_bucket,
      shifts: OnceLock::new(),
    })
  }

  fn find_at(
    &self,
    haystack: &[u8],
    start: usize,
    may_match: impl Fn(usize) -> bool,
  ) -> Option<LiteralMatch> {
    for bucket in self.longest_bucket..=self.shortest_bucket {
      if !may_match(bucket) || self.ids[bucket].is_empty() {
        continue;
      }
      let end = start + HEX_LENGTHS[bucket];
      if let Some(window) = haystack.get(start..end)
        && let Some(&pattern) = self.ids[bucket].get(&hash_key(window))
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

  fn find_matches(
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
        let eights = fours & (fours >> 4);
        let masks = [
          (eights & (eights >> 8)) as u16,
          eights as u16,
          (fours & (pairs >> 4)) as u16,
        ];
        let mut candidates = masks[self.shortest_bucket];
        let first_start = block_start;
        block_start += LANES;
        low = high;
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
}

fn is_lower_hex(byte: u8) -> bool {
  byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn hex_mask(bytes: &[u8; 16]) -> u32 {
  let lanes = Simd::from_array(*bytes);
  let digits = (lanes - Simd::splat(b'0')).simd_le(Simd::splat(9));
  let letters = (lanes - Simd::splat(b'a')).simd_le(Simd::splat(5));
  (digits | letters).to_bitmask() as u32
}

fn hash_key(bytes: &[u8]) -> u128 {
  match bytes.len() {
    6 => {
      let [a, b, c, d, e, f] = *bytes.first_chunk::<6>().expect("6-byte hash");
      u64::from_ne_bytes([a, b, c, d, e, f, 0, 0]).into()
    }
    8 => u64::from_ne_bytes(bytes.try_into().expect("8-byte hash")).into(),
    16 => u128::from_ne_bytes(bytes.try_into().expect("16-byte hash")),
    _ => unreachable!("unsupported hex hash length"),
  }
}
