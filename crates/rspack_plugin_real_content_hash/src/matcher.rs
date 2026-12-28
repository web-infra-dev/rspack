use aho_corasick::{
  Input, Match, MatchKind,
  automaton::Automaton,
  dfa::DFA,
  nfa::{contiguous, noncontiguous},
};
use rspack_util::streaming_matcher::MatchFinder;

use crate::hex_prefix;

// Prefer the faster DFA for ordinary hash sets, but bound its construction cost.
const DFA_PATTERN_BYTES_CAP: usize = 128 * 1024;

enum Engine {
  Dfa(DFA),
  Compact(contiguous::NFA),
  Sparse(noncontiguous::NFA),
}

pub(super) struct HashMatcher<'a> {
  patterns: Vec<&'a str>,
  engine: Box<Engine>,
  max_len: usize,
  hex_prefix_len: Option<usize>,
  pub(super) has_empty_pattern: bool,
}

impl<'a> HashMatcher<'a> {
  pub(super) fn new(patterns: Vec<&'a str>) -> Self {
    // All three representations share the trie's prefilter and match order.
    // At the same offset, prefer the longest hash (e.g. 4afcbe over 4afc).
    let trie = noncontiguous::NFA::builder()
      .match_kind(MatchKind::LeftmostLongest)
      .build(&patterns)
      .expect("failed to build the content hash matcher");
    let max_len = trie.max_pattern_len();
    let has_empty_pattern = trie.min_pattern_len() == 0;
    let hex_prefix_len = (trie.prefilter().is_none()
      && trie.min_pattern_len() >= 6
      && patterns
        .iter()
        .all(|p| p.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))))
    .then_some(trie.min_pattern_len());

    // Keep the original trie if the compact representation exceeds its size limit.
    let bytes: usize = patterns.iter().map(|p| p.len()).sum();
    let engine = if bytes <= DFA_PATTERN_BYTES_CAP
      && let Ok(dfa) = DFA::builder().build_from_noncontiguous(&trie)
    {
      Engine::Dfa(dfa)
    } else if let Ok(compact) = contiguous::NFA::builder().build_from_noncontiguous(&trie) {
      Engine::Compact(compact)
    } else {
      Engine::Sparse(trie)
    };
    Self {
      engine: Box::new(engine),
      hex_prefix_len,
      has_empty_pattern,
      max_len,
      patterns,
    }
  }

  pub(super) fn pattern(&self, found: Match) -> &'a str {
    self.patterns[found.pattern().as_usize()]
  }

  pub(super) fn scan_content(&self, text: &str, on_match: impl FnMut(Match)) {
    self.for_each_match(Input::new(text.as_bytes()), usize::MAX, on_match);
  }

  pub(super) fn replace_all_with(
    &self,
    text: &str,
    dst: &mut String,
    f: impl FnMut(&Match, &str, &mut String) -> bool,
  ) {
    match self.engine.as_ref() {
      Engine::Dfa(m) => m.try_replace_all_with(text, dst, f),
      Engine::Compact(m) => m.try_replace_all_with(text, dst, f),
      Engine::Sparse(m) => m.try_replace_all_with(text, dst, f),
    }
    .expect("unanchored search is supported")
  }

  // Keep the direct search in the caller when filtering is disabled.
  #[inline(always)]
  fn search(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
    fn scan(m: &impl Automaton, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
      m.try_find_iter(input)
        .expect("unanchored search is supported")
        .take_while(|m| m.start() < limit)
        .for_each(on_match);
    }

    // Dispatch once per region so the inner search loop uses a concrete automaton.
    match self.engine.as_ref() {
      Engine::Dfa(m) => scan(m, input, limit, on_match),
      Engine::Compact(m) => scan(m, input, limit, on_match),
      Engine::Sparse(m) => scan(m, input, limit, on_match),
    }
  }
}

impl MatchFinder for HashMatcher<'_> {
  fn max_pattern_len(&self) -> usize {
    self.max_len
  }

  fn for_each_match(&self, input: Input<'_>, limit: usize, mut on_match: impl FnMut(Match)) {
    // Short inputs cannot amortize a separate prefix scan.
    let Some(len) = self
      .hex_prefix_len
      .filter(|_| input.get_span().len() >= 256)
    else {
      return self.search(input, limit, on_match);
    };

    // An ordinary number can look like a hash. Resume filtering after a
    // small search, growing the region when candidates are close together.
    const REGION: usize = 256;
    let mut width = REGION;
    let mut start = input.start();
    let end = input.end();
    while start < end.min(limit) {
      let skip = hex_prefix::skip(&input.haystack()[start..end], len);
      start += skip;
      if start >= end.min(limit) {
        break;
      }
      width = if skip < 64 && start != input.start() {
        width * 4
      } else {
        REGION
      };

      // Include enough lookahead for the longest match starting before the
      // cut. For dense candidates or long patterns, search the rest at once.
      let cut = start + width;
      if width >= 16 * 1024 || self.max_len > REGION || cut >= limit || cut + self.max_len >= end {
        return self.search(input.span(start..end), limit, on_match);
      }
      let region = input.clone().span(start..cut + self.max_len - 1);
      start = cut;
      self.search(region, cut, |m| {
        start = start.max(m.end());
        on_match(m);
      });
    }
  }
}
