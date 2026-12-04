use std::ops::Range;

use rspack_util::streaming_matcher::LiteralMatch;

use super::HexScan;

const PREFIX: u8 = 1 << 7;
const MAX_UNPRODUCTIVE_STEPS: usize = 32;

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

  /// Report matches starting in the given range. If shifts stop skipping
  /// starts, report the first unchecked position so a caller can resume there.
  pub(super) fn find_matches(
    &self,
    haystack: &[u8],
    starts: Range<usize>,
    unproductive_steps: &mut usize,
    find_at: impl Fn(usize) -> Option<LiteralMatch>,
    mut on_match: impl FnMut(LiteralMatch) -> bool,
  ) -> HexScan {
    let limit = starts
      .end
      .min(haystack.len().saturating_sub(self.prefix_len - 1));
    let mut start = starts.start;
    while start < limit {
      let end = start + self.prefix_len;
      let shift = self.entries[gram_index(&haystack[end - self.gram_len..end])] & !PREFIX;
      if shift > 1 {
        start += usize::from(shift);
        *unproductive_steps = 0;
        continue;
      }
      if shift == 0
        && self.entries[gram_index(&haystack[start..start + self.gram_len])] & PREFIX != 0
        && let Some(found) = find_at(start)
      {
        start = found.end;
        *unproductive_steps = 0;
        if !on_match(found) {
          return HexScan::Stopped;
        }
        continue;
      }

      start += 1;
      *unproductive_steps += 1;
      if *unproductive_steps >= MAX_UNPRODUCTIVE_STEPS {
        return HexScan::StalledAt(start);
      }
    }
    HexScan::Complete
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
