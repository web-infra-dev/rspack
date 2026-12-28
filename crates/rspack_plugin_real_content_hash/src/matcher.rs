use aho_corasick::{
  Input, Match, MatchKind,
  automaton::Automaton,
  dfa::DFA,
  nfa::{contiguous, noncontiguous},
};
use rspack_core::rspack_sources::{DevToolMapSource, MapJsonFragment};
use rspack_util::streaming_matcher::{MatchFinder, StreamingMatcher};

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
  map_min_len: Option<usize>,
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
    let min_len = trie.min_pattern_len();
    let has_empty_pattern = min_len == 0;
    let hex_patterns = min_len >= 8
      && patterns
        .iter()
        .all(|p| p.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    let skip_hex_free_prefix = trie.prefilter().is_none() && hex_patterns;
    let map_min_len = hex_patterns.then_some(min_len);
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
      map_min_len,
      has_empty_pattern,
      max_len,
      patterns,
    }
  }

  pub(super) fn pattern(&self, found: Match) -> &'a str {
    self.patterns[found.pattern().as_usize()]
  }

  // A run of eight lowercase hex bytes cannot cross a JSON delimiter or
  // occur in a source map key. Numeric ignoreList entries are visited as-is.
  pub(super) fn scan_map(&self, map: &DevToolMapSource) -> Option<Vec<Match>> {
    let min_len = self.map_min_len?;
    let mut matches = Vec::new();
    map.visit_json_fragments(|fragment| match fragment {
      MapJsonFragment::Direct { text, position } => {
        if text.len() >= min_len {
          self.scan_map_field(text.as_bytes(), |m| {
            // Hex digits never expand during JSON serialization.
            let start = position(m.start());
            matches.push(Match::new(m.pattern(), start..start + m.len()));
          });
        }
      }
      MapJsonFragment::Escaped { offset, write } => {
        // JSON delimiters isolate this field, so all earlier matches remain valid.
        let mut stream = StreamingMatcher::with_match_finder(self, |m| {
          matches.push(Match::new(
            m.pattern(),
            offset + m.start()..offset + m.end(),
          ));
        });
        write(&mut stream).expect("scan escaped source map field");
        stream.finish();
      }
    });
    Some(matches)
  }

  fn scan_map_field(&self, bytes: &[u8], mut on_match: impl FnMut(Match)) {
    const WINDOW: usize = 16 * 1024;
    if !self.skip_hex_free_prefix {
      return self.search(Input::new(bytes), usize::MAX, on_match);
    }

    // Restart the prefix filter after a candidate instead of sending the
    // entire remaining sourcesContent entry through the automaton.
    let window = WINDOW.max(self.max_len.saturating_mul(2));
    let mut start = 0;
    while start < bytes.len() {
      start += hex_prefix::skip_map(&bytes[start..]);
      if start == bytes.len() {
        break;
      }
      let end = start.saturating_add(window).min(bytes.len());
      let input = Input::new(bytes).span(start..end);
      if end == bytes.len() {
        return self.search(input, usize::MAX, on_match);
      }
      // Defer starts in the overlap so the longest match is visible. Never
      // search inside a match already emitted by this window.
      let limit = end - self.max_len;
      start = limit;
      self.search(input, limit, |m| {
        start = start.max(m.end());
        on_match(m);
      });
    }
  }

  fn search(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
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
}

impl MatchFinder for HashMatcher<'_> {
  fn max_pattern_len(&self) -> usize {
    self.max_len
  }

  fn for_each_match(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
    let input = if self.skip_hex_free_prefix {
      let start = input.start();
      let end = input.end();
      let skip = hex_prefix::skip(&input.haystack()[start..end]);
      input.span(start + skip..end)
    } else {
      input
    };
    self.search(input, limit, on_match);
  }
}
