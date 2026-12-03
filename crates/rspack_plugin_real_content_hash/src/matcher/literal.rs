mod empty;

use std::{collections::BTreeMap, ops::Range};

use rspack_util::streaming_matcher::LiteralMatch;
use rustc_hash::FxHashMap;

use self::empty::EmptyMatcher;

pub(super) struct LiteralMatcher<'a> {
  by_length: Vec<(usize, FxHashMap<&'a [u8], usize>)>,
  empty: Option<EmptyMatcher>,
  shifts: Option<ShiftTable>,
}

impl<'a> LiteralMatcher<'a> {
  pub(super) fn new(patterns: &[&'a str]) -> Self {
    if patterns.iter().any(|pattern| pattern.is_empty()) {
      return Self {
        by_length: Vec::new(),
        empty: Some(EmptyMatcher::new(patterns)),
        shifts: None,
      };
    }

    let mut by_length = BTreeMap::<_, FxHashMap<_, _>>::new();
    for (id, pattern) in patterns.iter().enumerate() {
      by_length
        .entry(pattern.len())
        .or_default()
        .entry(pattern.as_bytes())
        .or_insert(id);
    }
    let shifts = by_length
      .first_key_value()
      .map(|(&len, _)| ShiftTable::new(patterns, len));
    Self {
      by_length: by_length.into_iter().rev().collect(),
      empty: None,
      shifts,
    }
  }

  pub(super) fn max_pattern_len(&self) -> usize {
    if let Some(empty) = &self.empty {
      empty.max_pattern_len
    } else {
      self.by_length.first().map_or(0, |(len, _)| *len)
    }
  }

  fn find_at(&self, haystack: &[u8], start: usize) -> Option<LiteralMatch> {
    self.by_length.iter().find_map(|(len, ids)| {
      let end = start + len;
      let pattern = *ids.get(haystack.get(start..end)?)?;
      Some(LiteralMatch {
        pattern,
        start,
        end,
      })
    })
  }

  pub(super) fn find_matches(
    &self,
    haystack: &[u8],
    start: usize,
    on_match: impl FnMut(LiteralMatch) -> bool,
  ) {
    if let Some(shifts) = &self.shifts {
      shifts.find_matches(
        haystack,
        start..haystack.len(),
        |start| self.find_at(haystack, start),
        on_match,
      );
    } else if let Some(empty) = &self.empty {
      empty.find_matches(haystack, start, on_match);
    }
  }
}

const PREFIX: u8 = 1 << 7;

/// Wu–Manber shifts computed from a fixed-length prefix of each pattern.
/// The high bit records which grams can also start a pattern.
pub(super) struct ShiftTable {
  entries: Box<[u8]>,
  prefix_len: usize,
  gram_len: usize,
}

impl ShiftTable {
  pub(super) fn new(patterns: &[&str], shortest_len: usize) -> Self {
    let prefix_len = shortest_len.min(16);
    let gram_len = match prefix_len {
      1 => 1,
      2 | 3 => 2,
      _ => 4,
    };
    let size = if gram_len == 1 { 1 << 8 } else { 1 << 16 };
    let mut entries = vec![(prefix_len - gram_len + 1) as u8; size].into_boxed_slice();
    for pattern in patterns {
      let prefix = &pattern.as_bytes()[..prefix_len];
      for (offset, gram) in prefix.windows(gram_len).enumerate() {
        let entry = &mut entries[gram_index(gram)];
        let shift = (prefix_len - gram_len - offset) as u8;
        *entry = (*entry & PREFIX) | (*entry & !PREFIX).min(shift);
      }
      entries[gram_index(&prefix[..gram_len])] |= PREFIX;
    }
    Self {
      entries,
      prefix_len,
      gram_len,
    }
  }

  /// Report matches whose starts are in the given range, using the full
  /// haystack for verification. Return false when the callback stops scanning.
  pub(super) fn find_matches(
    &self,
    haystack: &[u8],
    starts: Range<usize>,
    find_at: impl Fn(usize) -> Option<LiteralMatch>,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> bool {
    let limit = starts
      .end
      .min(haystack.len().saturating_sub(self.prefix_len - 1));
    let mut start = starts.start;
    while start < limit {
      let end = start + self.prefix_len;
      let shift = self.entries[gram_index(&haystack[end - self.gram_len..end])] & !PREFIX;
      if shift != 0 {
        start += usize::from(shift);
        continue;
      }
      if self.entries[gram_index(&haystack[start..start + self.gram_len])] & PREFIX != 0
        && let Some(found) = find_at(start)
      {
        start = found.end;
        if !on_match(found) {
          return false;
        }
      } else {
        start += 1;
      }
    }
    true
  }
}

fn gram_index(gram: &[u8]) -> usize {
  match gram {
    [byte] => usize::from(*byte),
    &[first, second] => usize::from(u16::from_le_bytes([first, second])),
    &[a, b, c, d] => (u32::from_le_bytes([a, b, c, d]).wrapping_mul(0x9e37_79b1) >> 16) as usize,
    _ => unreachable!("unsupported gram length"),
  }
}
