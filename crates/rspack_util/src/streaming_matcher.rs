//! Bounded buffering for non-overlapping searches over byte streams.

use std::io::{self, Write};

pub struct LiteralMatch {
  pub pattern: usize,
  pub start: usize,
  pub end: usize,
}

pub trait MatchFinder {
  fn max_pattern_len(&self) -> usize;

  /// Report non-overlapping matches in order, with offsets relative to the
  /// haystack. Stop when the callback returns false.
  fn find_matches(&self, haystack: &[u8], start: usize, on_match: impl FnMut(LiteralMatch) -> bool);
}

/// Preserve leftmost match selection across arbitrary write boundaries. A suffix
/// at least as long as the longest pattern stays pending until more input arrives.
pub struct StreamingMatcher<'a, F, M> {
  matcher: &'a M,
  on_match: F,
  buffer: Vec<u8>,
  capacity: usize,
  offset: usize,
  start: usize,
  last_match_end: Option<usize>,
}

impl<'a, F: FnMut(LiteralMatch), M: MatchFinder> StreamingMatcher<'a, F, M> {
  pub fn new(matcher: &'a M, on_match: F) -> Self {
    let capacity = (64 * 1024).max(matcher.max_pattern_len().saturating_mul(2) + 1);
    Self {
      matcher,
      on_match,
      buffer: Vec::with_capacity(capacity),
      capacity,
      offset: 0,
      start: 0,
      last_match_end: None,
    }
  }

  /// Resolve pending matches and return the complete input byte length.
  pub fn finish(mut self) -> usize {
    self.scan(true);
    self.offset
  }

  fn scan(&mut self, final_chunk: bool) {
    let limit = if final_chunk {
      self.buffer.len() + 1
    } else {
      self
        .buffer
        .len()
        .saturating_sub(self.matcher.max_pattern_len().max(1))
    };
    self
      .matcher
      .find_matches(&self.buffer, self.start - self.offset, |found| {
        if found.start >= limit {
          return false;
        }
        let end = self.offset + found.end;
        // Match the iterator's suppression of an empty match abutting the
        // previous match, including when the two appear in different windows.
        if found.start == found.end && self.last_match_end == Some(end) {
          return true;
        }
        (self.on_match)(LiteralMatch {
          pattern: found.pattern,
          start: self.offset + found.start,
          end,
        });
        self.last_match_end = Some(end);
        self.start = end;
        true
      });
    let consumed = limit.max(self.start - self.offset).min(self.buffer.len());
    self.buffer.drain(..consumed);
    self.offset += consumed;
    self.start = self.start.max(self.offset);
  }
}

impl<F: FnMut(LiteralMatch), M: MatchFinder> Write for StreamingMatcher<'_, F, M> {
  fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
    let len = bytes.len();
    while !bytes.is_empty() {
      let count = bytes.len().min(self.capacity - self.buffer.len());
      self.buffer.extend_from_slice(&bytes[..count]);
      bytes = &bytes[count..];
      if self.buffer.len() == self.capacity {
        self.scan(false);
      }
    }
    Ok(len)
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}
