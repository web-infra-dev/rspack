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
  skip_hex_free_prefix: bool,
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
    let skip_hex_free_prefix = trie.prefilter().is_none()
      && trie.min_pattern_len() >= 8
      && patterns
        .iter()
        .all(|p| p.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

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
      skip_hex_free_prefix,
      has_empty_pattern,
      max_len,
      patterns,
    }
  }

  pub(super) fn pattern(&self, found: Match) -> &'a str {
    self.patterns[found.pattern().as_usize()]
  }

  pub(super) fn scan_content(&self, text: &str, on_match: impl FnMut(Match)) {
    let start = if self.skip_hex_free_prefix {
      hex_prefix::skip(text.as_bytes())
    } else {
      0
    };
    // A byte span preserves the original offsets even at a non-UTF-8 boundary.
    self.for_each_match(
      Input::new(text.as_bytes()).span(start..text.len()),
      usize::MAX,
      on_match,
    );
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
}

impl MatchFinder for HashMatcher<'_> {
  fn max_pattern_len(&self) -> usize {
    self.max_len
  }

  fn for_each_match(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
    fn scan(m: &impl Automaton, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
      m.try_find_iter(input)
        .expect("unanchored search is supported")
        .take_while(|m| m.start() < limit)
        .for_each(on_match);
    }

    // Dispatch once per input so the inner search loop uses a concrete automaton.
    match self.engine.as_ref() {
      Engine::Dfa(m) => scan(m, input, limit, on_match),
      Engine::Compact(m) => scan(m, input, limit, on_match),
      Engine::Sparse(m) => scan(m, input, limit, on_match),
    }
  }
}
