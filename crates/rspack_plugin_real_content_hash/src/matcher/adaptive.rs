use std::sync::OnceLock;

use aho_corasick::{
  automaton::{Automaton, Candidate, Prefilter},
  dfa::DFA,
};
use rspack_util::streaming_matcher::LiteralMatch;

use super::{
  find_dfa_matches,
  hex::{HexMatcher, HexScan, HexWidths},
};

pub(super) const MIN_ADAPTIVE_BYTES: usize = 1024;
const MAX_SHORT_SKIP: usize = 384;
const PREFILTER_PROBES: usize = 4;
const PREFILTER_SAMPLE_BYTES: usize = 2 * 1024;
const HEX_WINDOW_BYTES: usize = 4 * 1024;
const MIN_AHO_WINDOW_BYTES: usize = 8 * 1024;
const MAX_AHO_WINDOW_BYTES: usize = 64 * 1024;

enum PrefilterSample {
  ShortSkip,
  LongSkips,
  Inconclusive,
}

pub(super) struct AdaptiveMatcher {
  matcher: DFA,
  widths: HexWidths,
  hex: OnceLock<HexMatcher>,
}

impl AdaptiveMatcher {
  pub(super) fn new(matcher: DFA, widths: HexWidths) -> Self {
    Self {
      matcher,
      widths,
      hex: OnceLock::new(),
    }
  }

  pub(super) fn dfa(&self) -> &DFA {
    &self.matcher
  }

  pub(super) fn find_matches(
    &self,
    patterns: &[&str],
    haystack: &[u8],
    mut start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    let end = haystack.len();
    let prefilter = self.matcher.prefilter().expect("Byte prefilter");
    let lookahead = self.matcher.max_pattern_len() - 1;
    let mut aho_window_bytes = MIN_AHO_WINDOW_BYTES;

    while end - start >= MIN_ADAPTIVE_BYTES {
      let from = match prefilter.find_in(haystack, (start..end).into()) {
        Candidate::None => return,
        Candidate::PossibleStartOfMatch(from) => from,
        Candidate::Match(found) => {
          find_dfa_matches(&self.matcher, haystack, found.start()..end, on_match);
          return;
        }
      };

      let sample = if end - from >= MIN_ADAPTIVE_BYTES {
        sample_prefilter(prefilter, haystack, from, lookahead)
      } else {
        PrefilterSample::Inconclusive
      };
      let (use_hex, window_bytes) = match sample {
        PrefilterSample::ShortSkip => {
          aho_window_bytes = MIN_AHO_WINDOW_BYTES;
          (true, HEX_WINDOW_BYTES)
        }
        PrefilterSample::LongSkips => {
          aho_window_bytes = MAX_AHO_WINDOW_BYTES;
          (false, aho_window_bytes)
        }
        PrefilterSample::Inconclusive => {
          let bytes = aho_window_bytes;
          // Sample less often while the byte prefilter keeps making progress.
          aho_window_bytes = (bytes * 2).min(MAX_AHO_WINDOW_BYTES);
          (false, bytes)
        }
      };
      let limit = from.saturating_add(window_bytes).min(end);
      // Starts in this window can still match through the boundary.
      let window_end = limit.saturating_add(lookahead).min(end);
      let mut next_start = limit;
      let mut keep_scanning = true;
      let report = |found: LiteralMatch| {
        if found.start >= limit {
          return false;
        }
        next_start = next_start.max(found.end);
        keep_scanning = on_match(found);
        keep_scanning
      };

      if use_hex {
        let hex = self
          .hex
          .get_or_init(|| HexMatcher::new(patterns, &self.widths));
        if let HexScan::StalledAt(resume) =
          hex.scan(patterns, &haystack[..window_end], from, report)
        {
          // Candidates in the look-ahead may have been checked with a
          // truncated suffix. Resume no later than the next window.
          find_dfa_matches(
            &self.matcher,
            haystack,
            resume.min(next_start)..end,
            on_match,
          );
          return;
        }
      } else {
        find_dfa_matches(&self.matcher, haystack, from..window_end, report);
      }
      if !keep_scanning {
        return;
      }
      start = next_start;
    }

    find_dfa_matches(&self.matcher, haystack, start..end, on_match);
  }
}

fn sample_prefilter(
  prefilter: &Prefilter,
  haystack: &[u8],
  from: usize,
  lookahead: usize,
) -> PrefilterSample {
  let probe_end = from
    .saturating_add(PREFILTER_SAMPLE_BYTES + lookahead)
    .min(haystack.len());
  let mut previous = from;
  for _ in 0..PREFILTER_PROBES {
    // A rare byte can be past the reported start. Advance past that byte
    // before measuring a new skip so one false candidate cannot count twice.
    let probe_start = previous + lookahead + 1;
    if probe_start >= probe_end {
      return PrefilterSample::Inconclusive;
    }
    let Some(candidate) = prefilter
      .find_in(haystack, (probe_start..probe_end).into())
      .into_option()
    else {
      return PrefilterSample::Inconclusive;
    };
    if candidate - probe_start < MAX_SHORT_SKIP {
      return PrefilterSample::ShortSkip;
    }
    previous = candidate;
  }
  PrefilterSample::LongSkips
}
