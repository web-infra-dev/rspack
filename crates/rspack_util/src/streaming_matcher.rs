//! Bounded buffering for non-overlapping Aho-Corasick searches over byte streams.

use std::io::{self, Write};

use aho_corasick::{AhoCorasick, Input, Match};

/// Non-overlapping search over an input window.
pub trait MatchFinder {
  /// Length in bytes of the longest possible match.
  fn max_pattern_len(&self) -> usize;

  /// Visit matches starting before the exclusive limit, even when they end after it.
  fn for_each_match(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match));
}

impl MatchFinder for AhoCorasick {
  fn max_pattern_len(&self) -> usize {
    self.max_pattern_len()
  }

  fn for_each_match(&self, input: Input<'_>, limit: usize, on_match: impl FnMut(Match)) {
    self
      .find_iter(input)
      .take_while(|m| m.start() < limit)
      .for_each(on_match)
  }
}

/// Preserve leftmost match selection across arbitrary write boundaries. A suffix
/// at least as long as the longest pattern stays pending until more input arrives.
pub struct StreamingMatcher<'a, F, M = AhoCorasick> {
  matcher: &'a M,
  on_match: F,
  buffer: Vec<u8>,
  capacity: usize,
  offset: usize,
  start: usize,
  last_match_end: Option<usize>,
}

impl<'a, F: FnMut(Match)> StreamingMatcher<'a, F> {
  pub fn new(matcher: &'a AhoCorasick, on_match: F) -> Self {
    Self::with_match_finder(matcher, on_match)
  }
}

impl<'a, F: FnMut(Match), M: MatchFinder> StreamingMatcher<'a, F, M> {
  /// Scan a stream with a custom match finder.
  pub fn with_match_finder(matcher: &'a M, on_match: F) -> Self {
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
    let input = Input::new(&self.buffer).span(self.start - self.offset..self.buffer.len());
    self.matcher.for_each_match(input, limit, |found| {
      let end = self.offset + found.end();
      // Match the iterator's suppression of an empty match abutting the
      // previous match, including when the two appear in different windows.
      if found.is_empty() && self.last_match_end == Some(end) {
        return;
      }
      (self.on_match)(Match::new(
        found.pattern(),
        self.offset + found.start()..end,
      ));
      self.last_match_end = Some(end);
      self.start = end;
    });
    let consumed = limit.max(self.start - self.offset).min(self.buffer.len());
    self.buffer.drain(..consumed);
    self.offset += consumed;
    self.start = self.start.max(self.offset);
  }
}

impl<F: FnMut(Match), M: MatchFinder> Write for StreamingMatcher<'_, F, M> {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.write_all(bytes)?;
    Ok(bytes.len())
  }

  fn write_all(&mut self, mut bytes: &[u8]) -> io::Result<()> {
    while bytes.len() >= self.capacity - self.buffer.len() {
      let (chunk, rest) = bytes.split_at(self.capacity - self.buffer.len());
      self.buffer.extend_from_slice(chunk);
      self.scan(false);
      bytes = rest;
    }
    self.buffer.extend_from_slice(bytes);
    Ok(())
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}
