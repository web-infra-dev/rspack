#[derive(Debug)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
struct WideChar {
  utf16_start: u32,
  byte_start: u32,
}

/// UTF-16 columns for a whole source. Only non-ASCII lines have character indexes.
#[derive(Debug)]
#[cfg_attr(allocative, derive(rspack_allocative::Allocative))]
pub struct LineIndex<'text> {
  #[cfg_attr(allocative, allocative(skip))]
  text: &'text str,
  line_starts: Vec<u32>,
  // Empty when the whole source is ASCII. Otherwise indexed by line number.
  line_wide_chars: Vec<Option<Box<[WideChar]>>>,
}

#[derive(Clone, Copy)]
pub struct IndexedLine<'text, 'index> {
  pub line: &'text str,
  wide: Option<&'index [WideChar]>,
}

#[derive(Default)]
struct ScanState {
  line_start: usize,
  extra_bytes: usize,
  chars: Vec<WideChar>,
}

impl<'text> LineIndex<'text> {
  pub fn new(text: &'text str) -> Self {
    Self::with_known_ascii(text, false)
  }

  pub fn with_known_ascii(text: &'text str, is_known_ascii: bool) -> Self {
    debug_assert!(!is_known_ascii || text.is_ascii());
    let mut index = Self {
      text,
      line_starts: if text.is_empty() { Vec::new() } else { vec![0] },
      line_wide_chars: Vec::new(),
    };
    if is_known_ascii {
      for newline in memchr::memchr_iter(b'\n', text.as_bytes()) {
        let next = newline + 1;
        if next < text.len() {
          index.line_starts.push(next as u32);
        }
      }
    } else {
      index.scan();
    }
    index
  }

  pub fn line_count(&self) -> usize {
    self.line_starts.len()
  }

  #[allow(unsafe_code)]
  pub fn get(&self, line: usize) -> Option<IndexedLine<'text, '_>> {
    if line >= self.line_count() {
      return None;
    }
    // SAFETY: The line number was checked against the line count above.
    Some(unsafe { self.get_unchecked(line) })
  }

  /// # Safety
  /// `line` must be less than `self.line_count()`.
  #[allow(unsafe_code)]
  pub(crate) unsafe fn get_unchecked(&self, line: usize) -> IndexedLine<'text, '_> {
    // SAFETY: The caller guarantees that `line` is a valid line number.
    let start = unsafe { *self.line_starts.get_unchecked(line) } as usize;
    let end = if line + 1 < self.line_count() {
      // SAFETY: The next line number was checked against the line count.
      (unsafe { *self.line_starts.get_unchecked(line + 1) }) as usize
    } else {
      self.text.len()
    };
    let text: &'text str = self.text;
    // SAFETY: Line starts are recorded in order at 0 or immediately after an
    // ASCII newline, so both offsets are ordered UTF-8 boundaries in `text`.
    let line_text = unsafe { text.get_unchecked(start..end) };
    let wide = if self.line_wide_chars.is_empty() {
      None
    } else {
      // SAFETY: Once populated, the wide-character vector has one slot per line.
      unsafe { self.line_wide_chars.get_unchecked(line) }.as_deref()
    };
    IndexedLine {
      line: line_text,
      wide,
    }
  }

  fn record_newline(&mut self, byte_start: usize, state: &mut ScanState) {
    self.finish_line(state);
    let next = byte_start + 1;
    if next < self.text.len() {
      self.line_starts.push(next as u32);
      if !self.line_wide_chars.is_empty() {
        self.line_wide_chars.push(None);
      }
    }
    state.line_start = next;
  }

  fn finish_line(&mut self, state: &mut ScanState) {
    if !state.chars.is_empty() {
      if self.line_wide_chars.is_empty() {
        self
          .line_wide_chars
          .resize_with(self.line_starts.len(), || None);
      }
      self.line_wide_chars[self.line_starts.len() - 1] =
        Some(std::mem::take(&mut state.chars).into_boxed_slice());
    }
    state.extra_bytes = 0;
  }

  /// The cursor may pass `limit` when a UTF-8 character crosses a SIMD block.
  fn scan_scalar_to(&mut self, cursor: &mut usize, limit: usize, state: &mut ScanState) {
    while *cursor < limit {
      let first_byte = self.text.as_bytes()[*cursor];
      if first_byte == b'\n' {
        self.record_newline(*cursor, state);
        *cursor += 1;
      } else if first_byte < 0x80 {
        *cursor += 1;
      } else {
        let byte_len = first_byte.leading_ones() as usize;
        debug_assert!((2..=4).contains(&byte_len));
        let byte_start = *cursor - state.line_start;
        let utf16_start = byte_start - state.extra_bytes;
        let wide_len = if byte_len == 4 { 2 } else { 1 };
        let extra_bytes = byte_len - wide_len;
        state.chars.push(WideChar {
          utf16_start: utf16_start as u32,
          byte_start: byte_start as u32,
        });
        state.extra_bytes += extra_bytes;
        *cursor += byte_len;
      }
    }
  }

  fn scan_generic(&mut self) {
    let mut cursor = 0;
    let mut state = ScanState::default();
    self.scan_scalar_to(&mut cursor, self.text.len(), &mut state);
    self.finish_line(&mut state);
  }

  #[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
  ))]
  #[inline(always)]
  fn record_ascii_newlines(&mut self, base: usize, mut mask: u64, state: &mut ScanState) {
    let text_len = self.text.len();
    if state.chars.is_empty() && self.line_wide_chars.is_empty() {
      let mut last_next = state.line_start;
      while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        let next = base + bit + 1;
        if next < text_len {
          self.line_starts.push(next as u32);
        }
        last_next = next;
        mask &= mask - 1;
      }
      state.line_start = last_next;
    } else {
      while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        self.record_newline(base + bit, state);
        mask &= mask - 1;
      }
    }
  }

  // Adapted from rust-analyzer's line-index scanner: ASCII blocks record
  // newlines in parallel; blocks containing UTF-8 are decoded one character
  // at a time. The other architectures use the scalar scanner.
  #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
  fn scan(&mut self) {
    if is_x86_feature_detected!("avx2") {
      // SAFETY: Runtime detection guarantees AVX2 support.
      unsafe { self.scan_avx2() }
    } else if cfg!(target_feature = "sse2") || is_x86_feature_detected!("sse2") {
      // SAFETY: Compile-time or runtime detection guarantees SSE2 support.
      unsafe { self.scan_sse2() }
    } else {
      self.scan_generic();
    }
  }

  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  fn scan(&mut self) {
    if cfg!(target_feature = "neon") || std::arch::is_aarch64_feature_detected!("neon") {
      // SAFETY: Compile-time or runtime detection guarantees NEON support.
      unsafe { self.scan_neon() }
    } else {
      self.scan_generic();
    }
  }

  #[cfg(not(any(
    target_arch = "x86",
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
  )))]
  fn scan(&mut self) {
    self.scan_generic();
  }

  #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
  #[target_feature(enable = "avx2")]
  #[allow(unsafe_code)]
  unsafe fn scan_avx2(&mut self) {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    let ptr = self.text.as_ptr();
    let len = self.text.len();
    let mut cursor = 0;
    let mut state = ScanState::default();
    let newline = _mm256_set1_epi8(b'\n' as i8);

    while cursor + 64 <= len {
      // SAFETY: The loop condition keeps both 32-byte unaligned loads inside `text`.
      let c0 = unsafe { _mm256_loadu_si256(ptr.add(cursor).cast::<__m256i>()) };
      let c1 = unsafe { _mm256_loadu_si256(ptr.add(cursor + 32).cast::<__m256i>()) };
      if _mm256_movemask_epi8(_mm256_or_si256(c0, c1)) == 0 {
        let m0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(c0, newline)) as u32;
        let m1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(c1, newline)) as u32;
        let mask = u64::from(m0) | (u64::from(m1) << 32);
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 64;
      } else {
        let limit = cursor + 64;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }

    while cursor + 32 <= len {
      // SAFETY: The loop condition keeps the 32-byte unaligned load inside `text`.
      let chunk = unsafe { _mm256_loadu_si256(ptr.add(cursor).cast::<__m256i>()) };
      if _mm256_movemask_epi8(chunk) == 0 {
        let mask = u64::from(_mm256_movemask_epi8(_mm256_cmpeq_epi8(chunk, newline)) as u32);
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 32;
      } else {
        let limit = cursor + 32;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }

    self.scan_scalar_to(&mut cursor, len, &mut state);
    self.finish_line(&mut state);
  }

  #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
  #[target_feature(enable = "sse2")]
  #[allow(unsafe_code)]
  unsafe fn scan_sse2(&mut self) {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    let ptr = self.text.as_ptr();
    let len = self.text.len();
    let mut cursor = 0;
    let mut state = ScanState::default();
    let newline = _mm_set1_epi8(b'\n' as i8);

    while cursor + 32 <= len {
      // SAFETY: The loop condition keeps both 16-byte unaligned loads inside `text`.
      let c0 = unsafe { _mm_loadu_si128(ptr.add(cursor).cast::<__m128i>()) };
      let c1 = unsafe { _mm_loadu_si128(ptr.add(cursor + 16).cast::<__m128i>()) };
      if _mm_movemask_epi8(_mm_or_si128(c0, c1)) == 0 {
        let m0 = _mm_movemask_epi8(_mm_cmpeq_epi8(c0, newline)) as u32;
        let m1 = _mm_movemask_epi8(_mm_cmpeq_epi8(c1, newline)) as u32;
        let mask = u64::from(m0 | (m1 << 16));
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 32;
      } else {
        let limit = cursor + 32;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }

    while cursor + 16 <= len {
      // SAFETY: The loop condition keeps the unaligned load inside `text`.
      let chunk = unsafe { _mm_loadu_si128(ptr.add(cursor).cast::<__m128i>()) };
      if _mm_movemask_epi8(chunk) == 0 {
        let mask = u64::from(_mm_movemask_epi8(_mm_cmpeq_epi8(chunk, newline)) as u32);
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 16;
      } else {
        let limit = cursor + 16;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }
    self.scan_scalar_to(&mut cursor, len, &mut state);
    self.finish_line(&mut state);
  }

  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  #[target_feature(enable = "neon")]
  #[allow(unsafe_code)]
  unsafe fn scan_neon(&mut self) {
    use std::arch::aarch64::*;

    const BIT_MASK_ARRAY: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

    let ptr = self.text.as_ptr();
    let len = self.text.len();
    let mut cursor = 0;
    let mut state = ScanState::default();
    let newline = vdupq_n_u8(b'\n');
    // SAFETY: `BIT_MASK_ARRAY` is a 16-byte static array.
    let bit_mask = unsafe { vld1q_u8(BIT_MASK_ARRAY.as_ptr()) };

    while cursor + 64 <= len {
      // SAFETY: The loop condition keeps all four 16-byte loads inside `text`.
      let v0 = unsafe { vld1q_u8(ptr.add(cursor)) };
      let v1 = unsafe { vld1q_u8(ptr.add(cursor + 16)) };
      let v2 = unsafe { vld1q_u8(ptr.add(cursor + 32)) };
      let v3 = unsafe { vld1q_u8(ptr.add(cursor + 48)) };

      let or_all = vorrq_u8(vorrq_u8(v0, v1), vorrq_u8(v2, v3));
      if vmaxvq_u8(or_all) < 0x80 {
        let m0 = vandq_u8(vceqq_u8(v0, newline), bit_mask);
        let m1 = vandq_u8(vceqq_u8(v1, newline), bit_mask);
        let m2 = vandq_u8(vceqq_u8(v2, newline), bit_mask);
        let m3 = vandq_u8(vceqq_u8(v3, newline), bit_mask);
        let p01 = vpaddq_u8(m0, m1);
        let p23 = vpaddq_u8(m2, m3);
        let p0123 = vpaddq_u8(p01, p23);
        let packed = vpaddq_u8(p0123, p0123);
        let mask = vgetq_lane_u64(vreinterpretq_u64_u8(packed), 0);
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 64;
      } else {
        let limit = cursor + 64;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }

    while cursor + 16 <= len {
      // SAFETY: The loop condition keeps the 16-byte load inside `text`.
      let chunk = unsafe { vld1q_u8(ptr.add(cursor)) };
      if vmaxvq_u8(chunk) < 0x80 {
        let matches = vceqq_u8(chunk, newline);
        let masked = vandq_u8(matches, bit_mask);
        let sum = vpaddq_u8(masked, masked);
        let sum = vpaddq_u8(sum, sum);
        let sum = vpaddq_u8(sum, sum);
        let mask = u64::from(vgetq_lane_u16(vreinterpretq_u16_u8(sum), 0));
        if mask != 0 {
          self.record_ascii_newlines(cursor, mask, &mut state);
        }
        cursor += 16;
      } else {
        let limit = cursor + 16;
        self.scan_scalar_to(&mut cursor, limit, &mut state);
      }
    }
    self.scan_scalar_to(&mut cursor, len, &mut state);
    self.finish_line(&mut state);
  }
}

impl<'text> IndexedLine<'text, '_> {
  /// Slice by UTF-16 columns, rejecting ranges beyond the line ending.
  #[inline]
  #[allow(unsafe_code)]
  pub(crate) fn checked_substring(&self, start: usize, end: usize) -> Option<&'text str> {
    if start > end {
      return None;
    }
    if self.wide.is_some() {
      return (end <= self.end_column()).then(|| self.substring(start, end));
    }

    // Only the last two byte positions can be inside a line ending.
    match self.line.len().checked_sub(end)? {
      0 if self.line.ends_with('\n') => return None,
      1 if self.line.ends_with("\r\n") => return None,
      _ => {}
    }
    // SAFETY: The line is ASCII, and both offsets were checked above.
    Some(unsafe { self.line.get_unchecked(start..end) })
  }

  /// Return the UTF-16 column at the end of the line, excluding its line ending.
  fn end_column(&self) -> usize {
    let content = self
      .line
      .strip_suffix("\r\n")
      .or_else(|| self.line.strip_suffix('\n'))
      .unwrap_or(self.line);
    let Some(last_wide) = self.wide.and_then(|wide| wide.last()) else {
      return content.len();
    };

    // Only ASCII follows the last indexed character.
    let byte_start = last_wide.byte_start as usize;
    let byte_len = content.as_bytes()[byte_start].leading_ones() as usize;
    let utf16_len = if byte_len == 4 { 2 } else { 1 };
    last_wide.utf16_start as usize + utf16_len + (content.len() - byte_start - byte_len)
  }

  /// Slice by UTF-16 columns, rounding a position inside a surrogate pair down
  /// to the start of its UTF-8 character.
  #[inline(always)]
  #[allow(unsafe_code)]
  pub fn substring(&self, start_utf16_index: usize, end_utf16_index: usize) -> &'text str {
    if end_utf16_index <= start_utf16_index {
      return "";
    }

    let Some(wide) = self.wide else {
      let start = start_utf16_index.min(self.line.len());
      let end = end_utf16_index.min(self.line.len());
      // SAFETY: A line without indexed characters is ASCII, and the clamped
      // offsets are ordered UTF-8 boundaries.
      return unsafe { self.line.get_unchecked(start..end) };
    };

    let to_byte = |index: usize| {
      if index >= self.line.len() {
        return self.line.len();
      }
      let position = wide.partition_point(|ch| ch.utf16_start as usize <= index);
      let Some(ch) = position.checked_sub(1).and_then(|i| wide.get(i)) else {
        return index;
      };
      let byte_start = ch.byte_start as usize;
      let byte_len = self.line.as_bytes()[byte_start].leading_ones() as usize;
      let wide_len = if byte_len == 4 { 2 } else { 1 };
      let after = index - ch.utf16_start as usize;
      if after < wide_len {
        byte_start
      } else {
        let extra_bytes = byte_start - ch.utf16_start as usize + byte_len - wide_len;
        index.saturating_add(extra_bytes).min(self.line.len())
      }
    };

    let start = to_byte(start_utf16_index);
    let end = to_byte(end_utf16_index);
    // SAFETY: Indexed starts are UTF-8 boundaries. Positions within a
    // surrogate pair round down; later positions land in ASCII runs or at
    // another indexed character, and both offsets clamp to the line length.
    unsafe { self.line.get_unchecked(start..end) }
  }
}

#[cfg(test)]
mod tests {
  use super::LineIndex;

  #[test]
  fn test_substring() {
    let index = LineIndex::new("foobar");
    assert_eq!(index.get(0).unwrap().substring(0, 3), "foo");
  }

  #[test]
  fn test_out_of_bounds() {
    let index = LineIndex::new("foobar");
    assert_eq!(index.get(0).unwrap().substring(0, 10), "foobar");
    assert_eq!(index.get(0).unwrap().substring(6, 10), "");
  }

  #[test]
  fn test_start_less_than_end() {
    let index = LineIndex::new("foobar");
    assert_eq!(index.get(0).unwrap().substring(3, 2), "");
  }

  #[test]
  fn test_start_and_end_equal() {
    let index = LineIndex::new("foobar");
    assert_eq!(index.get(0).unwrap().substring(3, 3), "");
  }

  #[test]
  fn test_multiple_byte_characters() {
    let index = LineIndex::new("🙈🙉🙊🐒");
    assert_eq!(index.get(0).unwrap().substring(2, 4), "🙉");
  }
}
