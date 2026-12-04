mod hex;

use std::simd::{Simd, cmp::SimdPartialOrd};

use aho_corasick::{
  AhoCorasick, AhoCorasickKind, Input, Match, MatchKind, automaton::Automaton, dfa::DFA,
};
use rspack_util::streaming_matcher::{LiteralMatch, MatchFinder};

use self::hex::{HexMatcher, HexPrefilter};

pub(super) struct HashMatcher<'a> {
  patterns: &'a [&'a str],
  searcher: Searcher,
}

enum Searcher {
  Aho(AhoCorasick),
  Hex(Box<HexMatcher>),
  Dfa {
    matcher: Box<DFA>,
    skip_hex_prefix: bool,
  },
  PrefilteredHex(Box<HexMatcher>, Box<HexPrefilter>),
}

impl<'a> HashMatcher<'a> {
  pub(super) fn new(patterns: &'a [&'a str]) -> Self {
    let can_use_simd = cfg!(any(
      all(target_arch = "aarch64", target_feature = "neon"),
      all(target_arch = "x86_64", target_feature = "sse2")
    ));
    if can_use_simd && let Some((matcher, prefilter)) = HexMatcher::new(patterns) {
      let matcher = Box::new(matcher);
      let searcher = match prefilter {
        Some(prefilter) => Searcher::PrefilteredHex(matcher, Box::new(prefilter)),
        None => Searcher::Hex(matcher),
      };
      return Self { patterns, searcher };
    }
    // Keep the cap on DFA construction and memory use.
    const DFA_PATTERN_BYTES_CAP: usize = 128 * 1024;
    let use_dfa = patterns.iter().map(|s| s.len()).sum::<usize>() <= DFA_PATTERN_BYTES_CAP;
    let can_skip_hex_prefix = can_use_simd
      && use_dfa
      && patterns.len() > 3
      && patterns
        .iter()
        .all(|pattern| pattern.len() >= 8 && pattern.bytes().all(is_lower_hex));
    let searcher = if can_skip_hex_prefix {
      let matcher = DFA::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .build(patterns)
        .expect("Invalid patterns");
      // Starting/rare-byte prefilters can still be useful for large dictionaries
      // if they share a few bytes. Defer to the automaton's actual selection.
      let skip_hex_prefix = matcher.prefilter().is_none();
      Searcher::Dfa {
        matcher: Box::new(matcher),
        skip_hex_prefix,
      }
    } else {
      Searcher::Aho(
        AhoCorasick::builder()
          .match_kind(MatchKind::LeftmostLongest)
          .kind(use_dfa.then_some(AhoCorasickKind::DFA))
          .build(patterns)
          .expect("Invalid patterns"),
      )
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
    let on_match = |_: &Match, matched: &str, dst: &mut String| {
      replace(matched, dst);
      true
    };
    match &self.searcher {
      Searcher::Aho(matcher) => matcher.replace_all_with(haystack, dst, on_match),
      Searcher::Dfa { matcher, .. } => matcher
        .try_replace_all_with(haystack, dst, on_match)
        .expect("DFA supports unanchored replacement"),
      Searcher::Hex(_) | Searcher::PrefilteredHex(..) => {
        let mut last = 0;
        self.find_matches(haystack.as_bytes(), 0, |found| {
          // ASCII hex matches start and end on UTF-8 character boundaries.
          dst.push_str(&haystack[last..found.start]);
          replace(&haystack[found.start..found.end], dst);
          last = found.end;
          true
        });
        dst.push_str(&haystack[last..]);
      }
    }
  }
}

impl MatchFinder for HashMatcher<'_> {
  fn max_pattern_len(&self) -> usize {
    match &self.searcher {
      Searcher::Aho(matcher) => matcher.max_pattern_len(),
      Searcher::Dfa { matcher, .. } => matcher.max_pattern_len(),
      Searcher::Hex(matcher) | Searcher::PrefilteredHex(matcher, _) => matcher.max_pattern_len(),
    }
  }

  fn find_matches(
    &self,
    haystack: &[u8],
    start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    let record = |found: Match| {
      on_match(LiteralMatch {
        pattern: found.pattern().as_usize(),
        start: found.start(),
        end: found.end(),
      })
    };
    match &self.searcher {
      Searcher::Aho(matcher) => {
        matcher
          .find_iter(Input::new(haystack).span(start..haystack.len()))
          .all(record);
      }
      Searcher::Hex(matcher) => matcher.find_matches(self.patterns, haystack, start, on_match),
      Searcher::PrefilteredHex(matcher, prefilter) => {
        matcher.find_prefiltered_matches(prefilter, self.patterns, haystack, start, on_match)
      }
      Searcher::Dfa {
        matcher,
        skip_hex_prefix,
      } => {
        // Short buffers have little room to recover the cost of the SIMD probe.
        const MIN_HEX_SCAN_BYTES: usize = 4 * 1024;
        let start = if *skip_hex_prefix && haystack.len() - start >= MIN_HEX_SCAN_BYTES {
          start + hex_free_prefix_len(&haystack[start..])
        } else {
          start
        };
        matcher
          .try_find_iter(Input::new(haystack).span(start..haystack.len()))
          .expect("DFA supports unanchored search")
          .all(record);
      }
    }
  }
}

// Skip complete blocks without any possible start. Once there is a candidate,
// let the DFA handle the rest, including dense hex text and overlapping matches.
fn hex_free_prefix_len(bytes: &[u8]) -> usize {
  const LANES: usize = 16;
  let (blocks, _) = bytes.as_chunks::<LANES>();
  let [first, rest @ ..] = blocks else {
    return 0;
  };
  if rest.is_empty() {
    return 0;
  }
  let mut low = hex_mask(first);
  for (index, block) in rest.iter().enumerate() {
    let high = hex_mask(block);
    // The next block provides look-ahead for starts near the end of this block.
    let mask = low | (high << LANES);
    let pairs = mask & (mask >> 1);
    let fours = pairs & (pairs >> 2);
    let eights = fours & (fours >> 4);
    if eights as u16 != 0 {
      return index * LANES;
    }
    low = high;
  }
  // Search the final full block and any partial block with the DFA.
  rest.len() * LANES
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
