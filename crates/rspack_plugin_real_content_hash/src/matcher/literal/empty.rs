use std::collections::VecDeque;

use rspack_util::streaming_matcher::LiteralMatch;

const ROOT: usize = 0;
const DEAD: usize = usize::MAX;

#[derive(Default)]
struct State {
  edges: Vec<(u8, usize)>,
  failed: usize,
  matched: Option<(usize, usize)>,
}

/// Preserve the previous zero-width matching behavior for custom asset hashes.
/// A failed prefix can continue at a viable suffix. When there is no viable
/// suffix, the empty pattern ends the search at the current match position.
pub(super) struct EmptyMatcher {
  states: Vec<State>,
  pub(super) max_pattern_len: usize,
}

impl EmptyMatcher {
  pub(super) fn new(patterns: &[&str]) -> Self {
    let mut states = vec![State::default()];
    let mut max_pattern_len = 0;
    for (id, pattern) in patterns.iter().enumerate() {
      let mut state = ROOT;
      for byte in pattern.bytes() {
        state = match edge(&states[state], byte) {
          Some(next) => next,
          None => {
            let next = states.len();
            states[state].edges.push((byte, next));
            states.push(State::default());
            next
          }
        };
      }
      states[state].matched.get_or_insert((id, pattern.len()));
      max_pattern_len = max_pattern_len.max(pattern.len());
    }

    let mut queue: VecDeque<_> = states[ROOT].edges.iter().map(|&(_, next)| next).collect();
    for &state in &queue {
      if states[state].matched.is_some() {
        states[state].failed = DEAD;
      }
    }
    while let Some(state) = queue.pop_front() {
      for index in 0..states[state].edges.len() {
        let (byte, next) = states[state].edges[index];
        queue.push_back(next);
        if states[next].matched.is_some() {
          states[next].failed = DEAD;
        } else {
          let failed = transition(&states, states[state].failed, byte, ROOT);
          states[next].failed = failed;
          states[next].matched = states.get(failed).and_then(|state| state.matched);
        }
      }
    }
    Self {
      states,
      max_pattern_len,
    }
  }

  fn find(&self, haystack: &[u8], start: usize) -> LiteralMatch {
    let (pattern, _) = self.states[ROOT].matched.expect("an empty pattern");
    let mut found = LiteralMatch {
      pattern,
      start,
      end: start,
    };
    let mut state = ROOT;
    for (offset, &byte) in haystack[start..].iter().enumerate() {
      state = transition(&self.states, state, byte, DEAD);
      let Some(visited) = self.states.get(state) else {
        break;
      };
      if let Some((pattern, length)) = visited.matched {
        let end = start + offset + 1;
        found = LiteralMatch {
          pattern,
          start: end - length,
          end,
        };
      }
    }
    found
  }

  pub(super) fn find_matches(
    &self,
    haystack: &[u8],
    mut start: usize,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    let mut last_end = None;
    while start <= haystack.len() {
      let mut found = self.find(haystack, start);
      if found.start == found.end && last_end == Some(found.end) {
        start += 1;
        if start > haystack.len() {
          break;
        }
        found = self.find(haystack, start);
      }
      start = found.end;
      last_end = Some(found.end);
      if !on_match(found) {
        break;
      }
    }
  }
}

fn edge(state: &State, byte: u8) -> Option<usize> {
  state
    .edges
    .iter()
    .find_map(|&(label, next)| (label == byte).then_some(next))
}

fn transition(states: &[State], mut state: usize, byte: u8, root_failure: usize) -> usize {
  while let Some(current) = states.get(state) {
    if let Some(next) = edge(current, byte) {
      return next;
    }
    if state == ROOT {
      return root_failure;
    }
    state = current.failed;
  }
  DEAD
}
