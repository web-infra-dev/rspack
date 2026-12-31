use std::{
  collections::VecDeque,
  simd::{
    Select, Simd,
    cmp::{SimdPartialEq, SimdPartialOrd},
    num::SimdUint,
  },
  str,
};

use bitflags::bitflags;
use memchr::{memchr2, memchr3};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::{
  Range,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, decode_css_keyword, is_css_modules_pure_magic_comment,
    lowercase_ascii_keyword, strip_vendor_prefix,
  },
  dependencies::{PropertyKind, special_value_is_candidate},
  parser::{
    BlockItemCandidates, BlockItemKind, BlockItemProgress, ComponentValues, RecoveryBoundary,
  },
};

const fn build_plain_ascii_name_byte_table() -> [bool; 256] {
  let mut table = [false; 256];
  let mut byte = 0usize;
  while byte < table.len() {
    table[byte] = (byte >= b'0' as usize && byte <= b'9' as usize)
      || (byte >= b'A' as usize && byte <= b'Z' as usize)
      || (byte >= b'a' as usize && byte <= b'z' as usize)
      || byte == b'_' as usize
      || byte == b'-' as usize;
    byte += 1;
  }
  table
}

const PLAIN_ASCII_NAME_BYTE: [bool; 256] = build_plain_ascii_name_byte_table();
const ASCII_NAME_LANES: Simd<u8, 16> =
  Simd::from_array([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);

const FLAT_PLAIN: u8 = 0;
const FLAT_END: u8 = 1;
const FLAT_LPAREN: u8 = 2;
const FLAT_RPAREN: u8 = 3;
const FLAT_SLASH: u8 = 4;
const FLAT_BAIL: u8 = 5;

const fn build_flat_value_class_table() -> [u8; 256] {
  let mut table = [FLAT_PLAIN; 256];
  table[C_SEMICOLON as usize] = FLAT_END;
  table[C_RIGHT_CURLY as usize] = FLAT_END;
  table[C_LEFT_PARENTHESIS as usize] = FLAT_LPAREN;
  table[C_RIGHT_PARENTHESIS as usize] = FLAT_RPAREN;
  table[C_SOLIDUS as usize] = FLAT_SLASH;
  table[C_LEFT_CURLY as usize] = FLAT_BAIL;
  table[C_QUOTATION_MARK as usize] = FLAT_BAIL;
  table[C_APOSTROPHE as usize] = FLAT_BAIL;
  table[C_REVERSE_SOLIDUS as usize] = FLAT_BAIL;
  table[C_LEFT_SQUARE as usize] = FLAT_BAIL;
  table[C_RIGHT_SQUARE as usize] = FLAT_BAIL;
  table
}

const FLAT_VALUE_CLASS: [u8; 256] = build_flat_value_class_table();

#[inline]
fn flat_value_candidate_mask(block: &[u8; 16]) -> u16 {
  // Bit 5 folds `[`, `\\`, `]` onto `{`, `|`, `}`. Only `|` itself is
  // an extra candidate; the scalar classifier still treats it as plain.
  let bytes = Simd::from_array(*block);
  let folded = bytes | Simd::splat(0x20);
  let parens = (bytes - Simd::splat(C_LEFT_PARENTHESIS)).simd_le(Simd::splat(1));
  let brackets = (folded - Simd::splat(C_LEFT_CURLY)).simd_le(Simd::splat(2));
  (parens
    | brackets
    | bytes.simd_eq(Simd::splat(C_QUOTATION_MARK))
    | bytes.simd_eq(Simd::splat(C_APOSTROPHE))
    | bytes.simd_eq(Simd::splat(C_SOLIDUS))
    | bytes.simd_eq(Simd::splat(C_SEMICOLON)))
  .to_bitmask() as u16
}

pub const C_LINE_FEED: u8 = b'\n';
pub const C_CARRIAGE_RETURN: u8 = b'\r';
pub const C_FORM_FEED: u8 = b'\x0c';

pub const C_TAB: u8 = b'\t';
pub const C_SPACE: u8 = b' ';

pub const C_SOLIDUS: u8 = b'/';
pub const C_REVERSE_SOLIDUS: u8 = b'\\';
pub const C_ASTERISK: u8 = b'*';

pub const C_LEFT_PARENTHESIS: u8 = b'(';
pub const C_RIGHT_PARENTHESIS: u8 = b')';
pub const C_LEFT_CURLY: u8 = b'{';
pub const C_RIGHT_CURLY: u8 = b'}';
pub const C_LEFT_SQUARE: u8 = b'[';
pub const C_RIGHT_SQUARE: u8 = b']';

pub const C_EXCLAMATION_MARK: u8 = b'!';
pub const C_QUOTATION_MARK: u8 = b'"';
pub const C_APOSTROPHE: u8 = b'\'';

pub const C_FULL_STOP: u8 = b'.';
pub const C_COLON: u8 = b':';
pub const C_SEMICOLON: u8 = b';';
pub const C_COMMA: u8 = b',';
pub const C_PERCENTAGE: u8 = b'%';
pub const C_AT_SIGN: u8 = b'@';

pub const C_LOW_LINE: u8 = b'_';
pub const C_LOWER_E: u8 = b'e';
pub const C_UPPER_E: u8 = b'E';

pub const C_NUMBER_SIGN: u8 = b'#';
pub const C_PLUS_SIGN: u8 = b'+';
pub const C_HYPHEN_MINUS: u8 = b'-';

pub type Pos = u32;

/// The lexical kind of a CSS token.
///
/// Tokens retain only byte ranges into the original source.  Comments are
/// emitted deliberately so that CSS Modules magic comments can be interpreted
/// without a second scan of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
  Eof,
  Ident,
  AtKeyword,
  Hash,
  IdHash,
  QuotedString,
  Url,
  Function,
  Number,
  Percentage,
  Dimension,
  WhiteSpace,
  Comment,
  BadComment,
  BadString,
  BadUrl,
  Delim,
  Colon,
  Semicolon,
  Comma,
  LeftParenthesis,
  RightParenthesis,
  LeftSquareBracket,
  RightSquareBracket,
  LeftCurlyBracket,
  RightCurlyBracket,
  IncludeMatch,
  DashMatch,
  PrefixMatch,
  SuffixMatch,
  SubstringMatch,
  Cdo,
  Cdc,
}

// Whitespace and punctuation whose token kind never depends on the next byte.
// Everything else uses the normal tokenizer, including comments and escapes.
const SIMPLE_TOKEN_START: [Option<TokenKind>; 256] = {
  let mut kinds = [None; 256];
  kinds[C_SPACE as usize] = Some(TokenKind::WhiteSpace);
  kinds[C_TAB as usize] = Some(TokenKind::WhiteSpace);
  kinds[C_LINE_FEED as usize] = Some(TokenKind::WhiteSpace);
  kinds[C_CARRIAGE_RETURN as usize] = Some(TokenKind::WhiteSpace);
  kinds[C_FORM_FEED as usize] = Some(TokenKind::WhiteSpace);
  kinds[C_COLON as usize] = Some(TokenKind::Colon);
  kinds[C_SEMICOLON as usize] = Some(TokenKind::Semicolon);
  kinds[C_COMMA as usize] = Some(TokenKind::Comma);
  kinds[C_LEFT_PARENTHESIS as usize] = Some(TokenKind::LeftParenthesis);
  kinds[C_RIGHT_PARENTHESIS as usize] = Some(TokenKind::RightParenthesis);
  kinds[C_LEFT_SQUARE as usize] = Some(TokenKind::LeftSquareBracket);
  kinds[C_RIGHT_SQUARE as usize] = Some(TokenKind::RightSquareBracket);
  kinds[C_LEFT_CURLY as usize] = Some(TokenKind::LeftCurlyBracket);
  kinds[C_RIGHT_CURLY as usize] = Some(TokenKind::RightCurlyBracket);
  kinds
};

impl TokenKind {
  #[inline]
  pub fn is_trivia(self) -> bool {
    matches!(self, Self::WhiteSpace | Self::Comment)
  }

  #[inline]
  pub fn is_scan_error(self) -> bool {
    matches!(self, Self::BadComment | Self::BadString | Self::BadUrl)
  }
}

/// A CSS token represented by ranges into the input string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
  pub kind: TokenKind,
  pub range: Range,
  pub value_range: Range,
  pub flags: TokenFlags,
}

impl Token {
  #[inline]
  pub const fn new(kind: TokenKind, range: Range, value_range: Range) -> Self {
    Self::with_flags(kind, range, value_range, TokenFlags::ascii())
  }

  #[inline]
  pub const fn with_flags(
    kind: TokenKind,
    range: Range,
    value_range: Range,
    flags: TokenFlags,
  ) -> Self {
    Self {
      kind,
      range,
      value_range,
      flags,
    }
  }
}

bitflags! {
    /// Properties collected while scanning a token. They let dependency parsing
    /// skip escape/null checks for the overwhelmingly common plain-ASCII path.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TokenFlags: u8 {
        const HAS_ESCAPE = 1 << 0;
        const HAS_NULL = 1 << 1;
        const IS_ASCII = 1 << 2;
    }
}

impl TokenFlags {
  #[inline]
  pub const fn ascii() -> Self {
    Self::IS_ASCII
  }

  #[inline]
  pub const fn has_escape(self) -> bool {
    self.contains(Self::HAS_ESCAPE)
  }

  #[inline]
  pub const fn has_null(self) -> bool {
    self.contains(Self::HAS_NULL)
  }

  #[inline]
  pub const fn is_ascii(self) -> bool {
    self.contains(Self::IS_ASCII)
  }

  #[inline]
  fn mark_escape(&mut self) {
    self.insert(Self::HAS_ESCAPE);
  }

  #[inline]
  fn mark_null(&mut self) {
    self.insert(Self::HAS_NULL);
  }

  #[inline]
  fn mark_non_ascii(&mut self) {
    self.remove(Self::IS_ASCII);
  }

  #[inline]
  fn merge(&mut self, other: Self) {
    let is_ascii = self.is_ascii() && other.is_ascii();
    self.insert(other);
    if !is_ascii {
      self.mark_non_ascii();
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trivia {
  pub range: Range,
  pub end: Pos,
  pub first_comment_start: Option<Pos>,
  pub has_white_space: bool,
}

impl Trivia {
  #[inline]
  pub fn has_whitespace(self) -> bool {
    self.has_white_space
  }
}

/// A significant token together with all immediately preceding whitespace and
/// comments.  The leading trivia is consumed once and never rescanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenWithTrivia {
  pub token: Token,
  pub leading: Trivia,
}

#[derive(Debug)]
pub struct Lexer<'s> {
  value: &'s [u8],
  scan_pos: Pos,
  function_kind: FunctionKind,
}

impl<'s> Lexer<'s> {
  pub fn new(value: &'s str) -> Self {
    assert!(value.len() <= Pos::MAX as usize, "CSS input is too large");
    Self {
      value: value.as_bytes(),
      scan_pos: 0,
      function_kind: FunctionKind::Other,
    }
  }

  #[inline]
  pub(crate) fn source_end(&self) -> Pos {
    self.value.len() as Pos
  }

  #[inline(always)]
  pub(crate) fn byte_at(&self, position: Pos) -> Option<u8> {
    self.value.get(position as usize).copied()
  }

  #[inline(always)]
  pub(crate) fn could_start_ident_at(&self, position: Pos) -> bool {
    self.byte_at(position).is_some_and(|byte| {
      matches!(byte, C_HYPHEN_MINUS | C_REVERSE_SOLIDUS) || is_name_start_byte(byte)
    })
  }

  /// A flat run has no semantic value events, no quotes, comments, escapes,
  /// brackets, or `{`, and (when `allow_parens` is true) only balanced
  /// non-URL parentheses. Returns `Ok(end)` at `;`, `}`, or EOF so callers can
  /// skip speculative block-item validation and token-by-token value scanning,
  /// or `Err(bail_pos)` at the first byte that prevented the fast path so
  /// callers never rescan overlapping suffixes.
  pub(crate) fn scan_flat_value(&self, start: usize, allow_parens: bool) -> Result<usize, usize> {
    let rest = &self.value[start..];
    let mut paren_depth = 0u32;
    let mut handle_candidate = |index, byte: u8| {
      match FLAT_VALUE_CLASS[byte as usize] {
        FLAT_PLAIN => {}
        FLAT_END => {
          return Some(if paren_depth == 0 {
            Ok(start + index)
          } else {
            Err(start + index)
          });
        }
        FLAT_LPAREN => {
          if !allow_parens || is_url_or_image_set_before_paren(&rest[..index]) {
            return Some(Err(start + index));
          }
          let Some(next_depth) = paren_depth.checked_add(1) else {
            return Some(Err(start + index));
          };
          paren_depth = next_depth;
        }
        FLAT_RPAREN => {
          if !allow_parens {
            return Some(Err(start + index));
          }
          let Some(next_depth) = paren_depth.checked_sub(1) else {
            return Some(Err(start + index));
          };
          paren_depth = next_depth;
        }
        FLAT_SLASH => {
          if rest.get(index + 1) == Some(&C_ASTERISK) {
            return Some(Err(start + index));
          }
        }
        _ => return Some(Err(start + index)),
      }
      None
    };

    let (blocks, tail) = rest.as_chunks::<16>();
    for (index, block) in blocks.iter().enumerate() {
      let mut candidates = flat_value_candidate_mask(block);
      // The lowest set lane is the next byte in source order, including
      // when a parenthesis or comment prefix lies across a block boundary.
      while candidates != 0 {
        let lane = candidates.trailing_zeros() as usize;
        candidates &= candidates - 1;
        if let Some(result) = handle_candidate(index * 16 + lane, block[lane]) {
          return result;
        }
      }
    }
    let tail_start = blocks.len() * 16;
    for (index, &byte) in tail.iter().enumerate() {
      if let Some(result) = handle_candidate(tail_start + index, byte) {
        return result;
      }
    }
    if paren_depth == 0 {
      Ok(start + rest.len())
    } else {
      Err(start + rest.len())
    }
  }

  /// Skip value text that cannot produce a dependency or change the block
  /// structure. Delimiters of ordinary functions are tracked without
  /// manufacturing tokens, and the scanner stops before dependency-bearing
  /// functions, ICSS symbols, selector-independent magic comments, or a
  /// declaration boundary.
  fn fast_forward_generic_value<F, C>(
    &mut self,
    state: &mut GenericValueScanState,
    options: GenericValueScanOptions,
    is_candidate: F,
    is_comment_candidate: C,
    icss_symbols: Option<&FxHashSet<&str>>,
    block_item: Option<BlockItemScan<'_>>,
  ) -> Option<BufferedToken>
  where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    self.scan_value(
      state,
      options,
      is_candidate,
      is_comment_candidate,
      icss_symbols,
      block_item,
    )
  }

  fn scan_value<F, C>(
    &mut self,
    state: &mut GenericValueScanState,
    options: GenericValueScanOptions,
    mut is_candidate: F,
    mut is_comment_candidate: C,
    icss_symbols: Option<&FxHashSet<&str>>,
    block_item: Option<BlockItemScan<'_>>,
  ) -> Option<BufferedToken>
  where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    let mut block_item = block_item;
    let mut position = self.scan_pos as usize;
    let scan_start = position;
    let mut candidate_token = None;
    if block_item
      .as_ref()
      .is_some_and(|candidate| !candidate.can_scan_value())
    {
      return None;
    }
    if !value_is_nested(state, &block_item) {
      // A dependency such as url(...) often ends the value. Its terminator
      // already belongs to the token stream, unless a component is open.
      if matches!(
        self.value.get(position),
        Some(&C_SEMICOLON | &C_RIGHT_CURLY)
      ) {
        return None;
      }
      // Each suffix byte is scanned by `scan_flat_value` at most once per
      // block item: a failed probe from probe_declaration or an earlier
      // re-entry records the bailout position so overlapping retries are skipped.
      if options.allow_flat_scan
        && !options.keep_comments
        && !options.preserve_strings
        && !options.preserve_delimiters
        && let Some(candidate) = block_item.as_mut()
        && position as Pos >= candidate.flat_probe_blocked_until
      {
        match self.scan_flat_value(position, !options.track_local_functions) {
          Ok(end) => {
            if end > position {
              note_opaque_value(&mut block_item);
            }
            self.scan_pos = end as Pos;
            return None;
          }
          Err(bail_pos) => {
            candidate.flat_probe_blocked_until = (bail_pos as Pos).saturating_add(1);
          }
        }
      }
    }
    let preserve_selector = block_item
      .as_ref()
      .is_some_and(|candidate| candidate.preserve_selector_tokens());
    let defer_rule_events =
      preserve_selector && options.property.is_none() && !options.preserve_delimiters;
    let preserve_delimiters =
      options.preserve_delimiters || (preserve_selector && !defer_rule_events);
    // Custom properties only need identifier lookups for ICSS references.
    // Functions and !important still use the normal special-value rules.
    let candidate_property = options
      .property
      .filter(|property| *property != PropertyKind::CustomProperty || icss_symbols.is_some());
    let validating = block_item.is_some();
    let mut trivia_start = position;
    let mut trivia_comment = None;
    let mut trivia_whitespace = false;
    while let Some(mut byte) = self.value.get(position).copied() {
      if is_white_space(byte) {
        trivia_whitespace = true;
        position = self.skip_white_space(position + 1);
        let Some(&next) = self.value.get(position) else {
          break;
        };
        byte = next;
      }

      if byte == C_SOLIDUS && self.value.get(position + 1) == Some(&C_ASTERISK) {
        let (kind, end, _, _, _) = self.scan_comment(position);
        if options.keep_comments && kind == TokenKind::Comment {
          let content = &self.value[position + 2..end.saturating_sub(2)];
          let mut first = 0usize;
          while content.get(first).is_some_and(|byte| is_white_space(*byte)) {
            first += 1;
          }
          if content.get(first) == Some(&b'c') {
            let content = unsafe { str::from_utf8_unchecked(content) };
            if is_comment_candidate(content) {
              break;
            }
          }
        }
        trivia_comment.get_or_insert(position as Pos);
        position = end;
        continue;
      }

      let leading = Trivia {
        range: Range::new(trivia_start as Pos, position as Pos),
        end: position as Pos,
        first_comment_start: trivia_comment,
        has_white_space: trivia_whitespace,
      };
      if matches!(byte, C_QUOTATION_MARK | C_APOSTROPHE) {
        if options.preserve_strings {
          break;
        }
        let (kind, end, _, _, _) = self.scan_string(position, byte);
        if kind == TokenKind::BadString && block_item.is_some() {
          break;
        }

        note_opaque_value(&mut block_item);
        position = end;
        trivia_start = position;
        trivia_comment = None;
        trivia_whitespace = false;
        continue;
      }

      // Only plain ASCII names can be skipped here. Hand escapes, NUL
      // and non-ASCII starts to the tokenizer before advancing the cursor.
      let starts_ident = match byte {
        C_HYPHEN_MINUS => self.starts_ident_at(position),
        C_REVERSE_SOLIDUS if self.starts_ident_at(position) => break,
        0 | 0x80..=0xff => break,
        _ => byte == C_LOW_LINE || byte.is_ascii_alphabetic(),
      };
      if starts_ident {
        let end = self.scan_plain_ascii_name(position + 1);
        if self.raw_name_needs_tokenizer(end) {
          break;
        }
        let flags = TokenFlags::ascii();
        let name = unsafe { str::from_utf8_unchecked(&self.value[position..end]) };
        let is_function = self.value.get(end) == Some(&C_LEFT_PARENTHESIS);
        let is_candidate = !flags.has_escape()
          && (is_candidate(name)
            || candidate_property
              .is_some_and(|property| special_value_is_candidate(property, name, icss_symbols)));
        // Plain url() always needs the tokenizer to distinguish a quoted
        // function from a URL token. Leave the cursor at the start of its name.
        if is_function && name.eq_ignore_ascii_case("url") {
          break;
        }
        let function = if is_function {
          FunctionKind::classify(name, flags)
        } else {
          FunctionKind::Other
        };
        let is_dependency_function = is_function
          && if options.track_local_functions {
            function.is_dependency()
          } else {
            function.is_url_dependency()
          };
        if block_item.as_ref().is_some_and(|candidate| {
          candidate.preserve_selector_tokens()
            && ((is_function && !defer_rule_events)
              || name.starts_with("--")
              || (!is_function && candidate.preserve_ident()))
        }) || flags.has_escape()
          || is_candidate
          || is_dependency_function
          || (is_function && preserve_delimiters)
        {
          let token_end = if is_function { end + 1 } else { end };
          candidate_token = Some(BufferedToken::new(
            TokenWithTrivia {
              token: Token::with_flags(
                if is_function {
                  TokenKind::Function
                } else {
                  TokenKind::Ident
                },
                Range::new(position as Pos, token_end as Pos),
                Range::new(position as Pos, end as Pos),
                flags,
              ),
              leading,
            },
            function,
          ));
          position = token_end;
          break;
        }
        if is_function {
          observe_opaque_value(
            &mut block_item,
            TokenKind::Function,
            position,
            end + 1,
            self.value,
            leading,
            function,
          );
        } else {
          note_opaque_value(&mut block_item);
        }
        if is_function {
          if !validating {
            state.consume(TokenKind::LeftParenthesis);
          }
          position = end + 1;
        } else {
          position = end;
        }
        trivia_start = position;
        trivia_comment = None;
        trivia_whitespace = false;
        continue;
      }

      let starts_number = match byte {
        b'0'..=b'9' => true,
        C_PLUS_SIGN | C_HYPHEN_MINUS | C_FULL_STOP => self.starts_number_at(position),
        _ => false,
      };
      if starts_number {
        let Some(end) = self.scan_raw_numeric_end(position) else {
          break;
        };
        note_opaque_value(&mut block_item);
        position = end;
        trivia_start = position;
        trivia_comment = None;
        trivia_whitespace = false;
        continue;
      }

      if preserve_selector && matches!(byte, C_NUMBER_SIGN | C_FULL_STOP | C_COLON | C_AT_SIGN) {
        break;
      }
      if validating
        && matches!(byte, C_LEFT_CURLY | C_RIGHT_PARENTHESIS | C_RIGHT_SQUARE)
        && !value_is_nested(state, &block_item)
      {
        break;
      }
      match byte {
        C_COMMA if preserve_selector => {
          // Selector arms need the comma when a declaration candidate is replayed.
          observe_opaque_value(
            &mut block_item,
            TokenKind::Comma,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          position += 1;
        }
        C_NUMBER_SIGN => {
          note_opaque_value(&mut block_item);
          let name_start = position + 1;
          if self.starts_ident_at(name_start)
            || self
              .value
              .get(name_start)
              .is_some_and(|byte| is_digit(*byte) || *byte == C_HYPHEN_MINUS)
          {
            let end = self.scan_plain_ascii_name(name_start);
            if end == name_start || self.raw_name_needs_tokenizer(end) {
              break;
            }
            position = end;
          } else {
            position = name_start;
          }
        }
        C_LEFT_PARENTHESIS => {
          if preserve_delimiters {
            break;
          }
          observe_opaque_value(
            &mut block_item,
            TokenKind::LeftParenthesis,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::LeftParenthesis);
          }
          position += 1;
        }
        C_RIGHT_PARENTHESIS => {
          if preserve_delimiters {
            break;
          }
          observe_opaque_value(
            &mut block_item,
            TokenKind::RightParenthesis,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::RightParenthesis);
          }
          position += 1;
        }
        C_LEFT_SQUARE => {
          if preserve_delimiters {
            break;
          }
          observe_opaque_value(
            &mut block_item,
            TokenKind::LeftSquareBracket,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::LeftSquareBracket);
          }
          position += 1;
        }
        C_RIGHT_SQUARE => {
          if preserve_delimiters {
            break;
          }
          observe_opaque_value(
            &mut block_item,
            TokenKind::RightSquareBracket,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::RightSquareBracket);
          }
          position += 1;
        }
        C_AT_SIGN if options.stop_at_top_level_left_curly => {
          break;
        }
        C_LEFT_CURLY
          if options.stop_at_top_level_left_curly && !value_is_nested(state, &block_item) =>
        {
          break;
        }
        C_LEFT_CURLY => {
          if preserve_delimiters {
            break;
          }
          observe_opaque_value(
            &mut block_item,
            TokenKind::LeftCurlyBracket,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::LeftCurlyBracket);
          }
          position += 1;
        }
        C_RIGHT_CURLY
          if value_expects(state, &block_item, TokenKind::RightCurlyBracket)
            && !preserve_delimiters =>
        {
          observe_opaque_value(
            &mut block_item,
            TokenKind::RightCurlyBracket,
            position,
            position + 1,
            self.value,
            leading,
            FunctionKind::Other,
          );
          if !validating {
            state.consume(TokenKind::RightCurlyBracket);
          }
          position += 1;
          if block_item
            .as_ref()
            .is_some_and(|candidate| !candidate.can_scan_value())
          {
            break;
          }
        }
        C_RIGHT_CURLY if preserve_delimiters || !value_is_nested(state, &block_item) => {
          break;
        }
        C_RIGHT_CURLY => position += 1,
        C_SEMICOLON
          if RecoveryBoundary::at(TokenKind::Semicolon, value_is_nested(state, &block_item))
            .is_some() =>
        {
          break;
        }
        C_EXCLAMATION_MARK
          if options.property.is_some() && !value_is_nested(state, &block_item) =>
        {
          break;
        }
        _ => {
          note_opaque_value(&mut block_item);
          position += 1;
        }
      }
      trivia_start = position;
      trivia_comment = None;
      trivia_whitespace = false;
    }
    // A surviving selector uses this trivia for :local/:global whitespace
    // validation. It has not been tokenized, so leave it to the next token.
    if preserve_selector && candidate_token.is_none() && position < self.value.len() {
      position = trivia_start;
    }
    self.scan_pos = position as Pos;
    debug_assert!(
      self.scan_pos >= scan_start as Pos,
      "fast_forward moved scan_pos backward from {scan_start} to {position}"
    );
    candidate_token
  }

  /// Skip selector text that cannot produce a CSS Modules dependency.
  /// Attribute selectors remain opaque across calls through `square_depth`;
  /// the scanner stops before dependency candidates and structural tokens so
  /// the normal token stream remains the sole owner of parser state changes.
  pub(crate) fn fast_forward_selector<F, C>(
    &mut self,
    square_depth: &mut u32,
    keep_comments: bool,
    has_mode: bool,
    mut is_ident_candidate: F,
    mut is_comment_candidate: C,
  ) -> bool
  where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    let mut position = self.scan_pos as usize;
    let scan_start = position;
    let mut invalidates_composes = false;
    let mut trivia_start = None;

    while position < self.value.len() {
      let byte = self.value[position];

      if is_white_space(byte) {
        trivia_start.get_or_insert(position);
        position += 1;
        continue;
      }

      if byte == C_SOLIDUS && self.value.get(position + 1) == Some(&C_ASTERISK) {
        let (kind, end, _, _, _) = self.scan_comment(position);
        if keep_comments && kind == TokenKind::Comment {
          let content = &self.value[position + 2..end.saturating_sub(2)];
          // SAFETY: comments are slices of the original UTF-8 input.
          let content = unsafe { str::from_utf8_unchecked(content) };
          if is_comment_candidate(content) {
            break;
          }
        }
        trivia_start.get_or_insert(position);
        position = end;
        continue;
      }

      if *square_depth > 0 {
        if byte == C_REVERSE_SOLIDUS && self.is_valid_escape_at(position) {
          position = self.scan_escape(position);
          trivia_start = None;
          continue;
        }
        match byte {
          C_QUOTATION_MARK | C_APOSTROPHE => {
            position = self.scan_string(position, byte).1;
          }
          C_LEFT_SQUARE => {
            *square_depth += 1;
            position += 1;
          }
          C_RIGHT_SQUARE => {
            *square_depth -= 1;
            position += 1;
          }
          _ => position += 1,
        }
        trivia_start = None;
        continue;
      }

      let starts_ident = match byte {
        C_HYPHEN_MINUS | C_REVERSE_SOLIDUS => self.starts_ident_at(position),
        _ => is_name_start_byte(byte),
      };
      if starts_ident {
        let end = self.scan_name(position);
        if end == position {
          break;
        }
        // Functions own balanced-stack state in the dependency
        // scanner. In particular, `url()` and `image-set()` can
        // produce dependencies even when invalid CSS made them
        // appear while recovering from a selector. Leave the name
        // to the regular tokenizer so it can emit `Function`.
        if self.value.get(end) == Some(&C_LEFT_PARENTHESIS) {
          break;
        }
        let name = &self.value[position..end];
        // SAFETY: scanned names start and end on UTF-8 boundaries.
        let name = unsafe { str::from_utf8_unchecked(name) };
        if is_ident_candidate(name) {
          break;
        }
        invalidates_composes = true;
        trivia_start = None;
        position = end;
        continue;
      }

      let starts_number = match byte {
        b'0'..=b'9' => true,
        C_PLUS_SIGN | C_HYPHEN_MINUS | C_FULL_STOP => self.starts_number_at(position),
        _ => false,
      };
      if starts_number {
        invalidates_composes = true;
        trivia_start = None;
        position = self.scan_numeric(position).1;
        continue;
      }

      match byte {
        C_LEFT_SQUARE => {
          invalidates_composes = true;
          *square_depth = 1;
          trivia_start = None;
          position += 1;
        }
        // Outside an attribute selector a string may belong to
        // `url()` or `image-set()`, whose balanced-stack kind decides
        // whether it creates a dependency.
        C_QUOTATION_MARK | C_APOSTROPHE => break,
        C_FULL_STOP | C_NUMBER_SIGN | C_COLON if has_mode => break,
        C_NUMBER_SIGN => {
          let name_start = position + 1;
          position = if self.starts_ident_at(name_start)
            || self
              .value
              .get(name_start)
              .is_some_and(|byte| is_digit(*byte) || *byte == C_HYPHEN_MINUS)
          {
            self.scan_name(name_start)
          } else {
            name_start
          };
          invalidates_composes = true;
          trivia_start = None;
        }
        C_RIGHT_PARENTHESIS => {
          position = trivia_start.unwrap_or(position);
          break;
        }
        C_LEFT_PARENTHESIS | C_LEFT_CURLY | C_RIGHT_CURLY | C_COMMA | C_SEMICOLON | C_AT_SIGN => {
          break;
        }
        _ => {
          invalidates_composes = true;
          trivia_start = None;
          position += 1;
        }
      }
    }

    self.scan_pos = position as Pos;
    debug_assert!(
      self.scan_pos >= scan_start as Pos,
      "selector fast-forward moved scan_pos backward from {scan_start} to {position}"
    );
    invalidates_composes
  }

  /// Skip a balanced delimiter run whose opening token has already been
  /// consumed. Only `RightParenthesis`, `RightSquareBracket`, and
  /// `RightCurlyBracket` are accepted as `end`.
  ///
  /// Returns the range from the opening token through the matching closing
  /// token on success. The caller is responsible for passing the position
  /// just past the opening token.
  ///
  /// Nested delimiters are tracked on a local stack. Strings, comments,
  /// escapes, and non-ASCII code points are skipped without tokenizing so
  /// their content can never close the run. The scan is transactional: on
  /// failure (EOF or an unbalanced closing token) `scan_pos` is left
  /// unchanged and `None` is returned so the caller can fall back to the
  /// regular tokenizer, which remains the sole owner of parser state
  /// changes.
  pub(crate) fn fast_forward(&mut self, end: TokenKind) -> Option<Range> {
    match end {
      TokenKind::RightParenthesis
      | TokenKind::RightSquareBracket
      | TokenKind::RightCurlyBracket => {}
      _ => unreachable!("fast_forward accepts only closing bracket kinds"),
    }
    let open_start = self.scan_pos;
    let mut stack: SmallVec<[TokenKind; 8]> = SmallVec::new();
    stack.push(end);
    let mut position = open_start as usize;
    let bytes = self.value;
    while position < bytes.len() {
      let byte = bytes[position];
      match byte {
        C_QUOTATION_MARK | C_APOSTROPHE => {
          let (kind, string_end, _, _, _) = self.scan_string(position, byte);
          if kind == TokenKind::BadString {
            return None;
          }
          position = string_end;
        }
        C_SOLIDUS if bytes.get(position + 1) == Some(&C_ASTERISK) => {
          let (kind, comment_end, _, _, _) = self.scan_comment(position);
          if kind == TokenKind::BadComment {
            return None;
          }
          position = comment_end;
        }
        C_REVERSE_SOLIDUS if self.is_valid_escape_at(position) => {
          position = self.scan_escape(position);
        }
        C_LEFT_PARENTHESIS => {
          stack.push(TokenKind::RightParenthesis);
          position += 1;
        }
        C_LEFT_SQUARE => {
          stack.push(TokenKind::RightSquareBracket);
          position += 1;
        }
        C_LEFT_CURLY => {
          stack.push(TokenKind::RightCurlyBracket);
          position += 1;
        }
        C_RIGHT_PARENTHESIS | C_RIGHT_SQUARE | C_RIGHT_CURLY => {
          if *stack.last().expect("delimiter stack never empties") != kind_to_right(byte) {
            return None;
          }
          stack.pop();
          position += 1;
          if stack.is_empty() {
            self.scan_pos = position as Pos;
            debug_assert!(
              self.scan_pos >= open_start,
              "fast_forward moved scan_pos backward from {open_start} to {position}"
            );
            return Some(Range::new(open_start, position as Pos));
          }
        }
        // A semicolon ends an at-rule prelude regardless of nesting
        // depth. Bail so the regular tokenizer resumes and the
        // dependency scanner completes the at-rule at the semicolon.
        C_SEMICOLON => return None,
        _ if byte >= 0x80 => {
          position += self.utf8_width_at(position);
        }
        _ => position += 1,
      }
    }
    None
  }

  pub(crate) fn slice(&self, start: Pos, end: Pos) -> Option<&'s str> {
    let range = Range::new(start, end);
    let start = start as usize;
    let end = end as usize;
    if start > end || end > self.value.len() {
      return None;
    }
    // SAFETY: Lexer-generated positions always delimit complete tokens or
    // source fragments and therefore stay on UTF-8 code point boundaries.
    Some(unsafe { slice_unchecked(self.value, &range) })
  }

  #[inline(always)]
  pub(crate) fn slice_trusted(&self, start: Pos, end: Pos) -> &'s str {
    debug_assert!(start <= end && end <= self.value.len() as Pos);
    // SAFETY: Token ranges and parser positions originate from this
    // lexer, so they delimit valid UTF-8 source boundaries.
    unsafe { slice_unchecked(self.value, &Range::new(start, end)) }
  }
}

impl Lexer<'_> {
  pub fn slice_range<'a>(input: &'a str, range: &Range) -> Option<&'a str> {
    let start = range.start as usize;
    let end = range.end as usize;
    if start > end
      || end > input.len()
      || !input.is_char_boundary(start)
      || !input.is_char_boundary(end)
    {
      return None;
    }
    // SAFETY: The range was checked against the original `str` above.
    Some(unsafe { slice_unchecked(input.as_bytes(), range) })
  }
}

unsafe fn slice_unchecked<'a>(input: &'a [u8], range: &Range) -> &'a str {
  unsafe {
    let value = input.get_unchecked(range.start as usize..range.end as usize);
    str::from_utf8_unchecked(value)
  }
}

impl Lexer<'_> {
  #[inline]
  pub(crate) fn scan_pos(&self) -> Pos {
    self.scan_pos
  }
}

impl<'s> Lexer<'s> {
  /// Return the next CSS token without allocating or decoding its value.
  ///
  /// `TokenKind::Eof` is returned after the input is exhausted. Unterminated
  /// comments, strings, and URLs are represented by the corresponding
  /// `Bad*` token kinds, so EOF and tokenizer errors are never conflated.
  #[inline]
  pub fn next_token(&mut self) -> Token {
    self.function_kind = FunctionKind::Other;
    let start = self.scan_pos as usize;
    let len = self.value.len();
    if start >= len {
      self.scan_pos = len as Pos;
      return Token::new(
        TokenKind::Eof,
        Range::new(len as Pos, len as Pos),
        Range::new(len as Pos, len as Pos),
      );
    }

    let byte = self.value[start];
    let (kind, end, value_start, value_end, flags) = match byte {
      C_SPACE | C_TAB | C_LINE_FEED | C_CARRIAGE_RETURN | C_FORM_FEED => {
        self.scan_whitespace(start)
      }
      C_QUOTATION_MARK => self.scan_string(start, C_QUOTATION_MARK),
      C_APOSTROPHE => self.scan_string(start, C_APOSTROPHE),
      C_NUMBER_SIGN => {
        let value_start = start + 1;
        if self.starts_ident_at(value_start) {
          let (end, flags) = self.scan_name_with_flags(value_start);
          (TokenKind::IdHash, end, value_start, end, flags)
        } else if self
          .value
          .get(value_start)
          .is_some_and(|byte| is_digit(*byte) || *byte == C_HYPHEN_MINUS)
        {
          let (end, flags) = self.scan_name_with_flags(value_start);
          (TokenKind::Hash, end, value_start, end, flags)
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_LEFT_PARENTHESIS => (
        TokenKind::LeftParenthesis,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_RIGHT_PARENTHESIS => (
        TokenKind::RightParenthesis,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_LEFT_SQUARE => (
        TokenKind::LeftSquareBracket,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_RIGHT_SQUARE => (
        TokenKind::RightSquareBracket,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_LEFT_CURLY => (
        TokenKind::LeftCurlyBracket,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_RIGHT_CURLY => (
        TokenKind::RightCurlyBracket,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_COLON => (
        TokenKind::Colon,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_SEMICOLON => (
        TokenKind::Semicolon,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_COMMA => (
        TokenKind::Comma,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
      C_PLUS_SIGN => {
        if self.starts_number_at(start) {
          self.scan_numeric(start)
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_HYPHEN_MINUS => {
        if self.starts_number_at(start) {
          self.scan_numeric(start)
        } else if self.value[start..].starts_with(b"-->") {
          (
            TokenKind::Cdc,
            start + 3,
            start,
            start + 3,
            TokenFlags::ascii(),
          )
        } else if self.starts_ident_at(start) {
          return self.scan_ident_like(start);
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_FULL_STOP => {
        if self.starts_number_at(start) {
          self.scan_numeric(start)
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_SOLIDUS => {
        if self.value.get(start + 1) == Some(&C_ASTERISK) {
          self.scan_comment(start)
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_AT_SIGN => {
        let value_start = start + 1;
        if self.starts_ident_at(value_start) {
          let (end, flags) = self.scan_name_with_flags(value_start);
          (TokenKind::AtKeyword, end, value_start, end, flags)
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      C_REVERSE_SOLIDUS => {
        if self.is_valid_escape_at(start) {
          return self.scan_ident_like(start);
        } else {
          (
            TokenKind::Delim,
            start + 1,
            start,
            start + 1,
            TokenFlags::ascii(),
          )
        }
      }
      b'0'..=b'9' => self.scan_numeric(start),
      b'<' if self.value[start..].starts_with(b"<!--") => (
        TokenKind::Cdo,
        start + 4,
        start,
        start + 4,
        TokenFlags::ascii(),
      ),
      b'$' if self.value[start..].starts_with(b"$=") => (
        TokenKind::SuffixMatch,
        start + 2,
        start,
        start + 2,
        TokenFlags::ascii(),
      ),
      b'^' if self.value[start..].starts_with(b"^=") => (
        TokenKind::PrefixMatch,
        start + 2,
        start,
        start + 2,
        TokenFlags::ascii(),
      ),
      b'|' if self.value[start..].starts_with(b"|=") => (
        TokenKind::DashMatch,
        start + 2,
        start,
        start + 2,
        TokenFlags::ascii(),
      ),
      b'~' if self.value[start..].starts_with(b"~=") => (
        TokenKind::IncludeMatch,
        start + 2,
        start,
        start + 2,
        TokenFlags::ascii(),
      ),
      b'*' if self.value[start..].starts_with(b"*=") => (
        TokenKind::SubstringMatch,
        start + 2,
        start,
        start + 2,
        TokenFlags::ascii(),
      ),
      _ if self.starts_ident_at(start) => return self.scan_ident_like(start),
      _ => (
        TokenKind::Delim,
        start + 1,
        start,
        start + 1,
        TokenFlags::ascii(),
      ),
    };

    self.scan_pos = end as Pos;
    debug_assert!(
      self.scan_pos >= start as Pos,
      "scan_pos moved backward from {start} to {}",
      self.scan_pos
    );
    Token::with_flags(
      kind,
      Range::new(start as Pos, end as Pos),
      Range::new(value_start as Pos, value_end as Pos),
      flags,
    )
  }

  #[inline]
  fn scan_whitespace(&self, start: usize) -> (TokenKind, usize, usize, usize, TokenFlags) {
    let bytes = self.value;
    let mut end = start;
    while end < bytes.len() && is_white_space(bytes[end]) {
      end += 1;
    }
    (TokenKind::WhiteSpace, end, start, end, TokenFlags::ascii())
  }

  fn scan_comment(&self, start: usize) -> (TokenKind, usize, usize, usize, TokenFlags) {
    let bytes = self.value;
    let mut end = start + 2;
    let mut flags = TokenFlags::ascii();
    while end < bytes.len() {
      if bytes[end] == C_ASTERISK && bytes.get(end + 1) == Some(&C_SOLIDUS) {
        return (TokenKind::Comment, end + 2, start + 2, end, flags);
      }
      if bytes[end] == 0 {
        flags.mark_null();
      } else if !bytes[end].is_ascii() {
        flags.mark_non_ascii();
      }
      end += if bytes[end] < 0x80 {
        1
      } else {
        self.utf8_width_at(end)
      };
    }
    (
      TokenKind::BadComment,
      bytes.len(),
      start + 2,
      bytes.len(),
      flags,
    )
  }

  fn scan_string(&self, start: usize, quote: u8) -> (TokenKind, usize, usize, usize, TokenFlags) {
    let mut end = start + 1;
    let mut flags = TokenFlags::ascii();
    loop {
      // Scan short runs with a bounded scalar loop. This keeps the common
      // short-string path branch-friendly, preserves the exact first error
      // position, and pays the bulk search cost only for long runs.
      let short_end = end.saturating_add(32).min(self.value.len());
      while end < short_end {
        let byte = self.value[end];
        if byte == quote {
          return (TokenKind::QuotedString, end + 1, start + 1, end, flags);
        }
        if is_new_line(byte) {
          return (TokenKind::BadString, end, start + 1, end, flags);
        }
        if byte == 0 {
          flags.mark_null();
        } else if !byte.is_ascii() {
          flags.mark_non_ascii();
        }
        if byte == C_REVERSE_SOLIDUS {
          flags.mark_escape();
          if self.value.get(end + 1).is_some_and(|next| !next.is_ascii()) {
            flags.mark_non_ascii();
          }
          if self
            .value
            .get(end + 1)
            .is_some_and(|next| is_new_line(*next))
          {
            end += 1;
            if self.value.get(end) == Some(&C_CARRIAGE_RETURN)
              && self.value.get(end + 1) == Some(&C_LINE_FEED)
            {
              end += 1;
            }
            end += 1;
          } else if self.is_valid_escape_at(end) {
            end = self.scan_escape(end);
          } else {
            end += 1;
          }
        } else {
          end += self.utf8_width_at(end);
        }
      }
      if end == self.value.len() {
        return (TokenKind::BadString, end, start + 1, end, flags);
      }
      // Bulk search: skip ordinary string content with a vectorized search
      // for the next quote, escape, or line feed.
      let rest = &self.value[end..];
      let end_rel = memchr3(quote, C_REVERSE_SOLIDUS, C_LINE_FEED, rest).unwrap_or(rest.len());
      // A carriage return or form feed ends the string before any later
      // quote, escape, or line feed, so report it at its exact position.
      let segment_end =
        memchr2(C_CARRIAGE_RETURN, C_FORM_FEED, &rest[..end_rel]).unwrap_or(end_rel);
      // Null and non-ASCII bytes inside the skipped run only affect token
      // flags; their exact positions do not matter. Only the bytes before a
      // terminating carriage return or form feed belong to the string.
      if memchr::memchr(b'\0', &rest[..segment_end]).is_some() {
        flags.mark_null();
      }
      if !rest[..segment_end].is_ascii() {
        flags.mark_non_ascii();
      }
      end += segment_end;
      if segment_end != end_rel {
        return (TokenKind::BadString, end, start + 1, end, flags);
      }
      // end now points at a quote, escape, line feed, or EOF. The scalar
      // loop handles it with the original per-byte logic.
    }
  }

  #[inline]
  fn scan_ident_like(&mut self, start: usize) -> Token {
    let (name_end, flags, next) = self.scan_name_impl(start, true);
    if next == Some(C_LEFT_PARENTHESIS) {
      return self.scan_function_like(start, name_end, flags);
    }
    self.scan_pos = name_end as Pos;
    let range = Range::new(start as Pos, self.scan_pos);
    Token::with_flags(TokenKind::Ident, range, range, flags)
  }

  fn scan_function_like(&mut self, start: usize, name_end: usize, name_flags: TokenFlags) -> Token {
    let open_end = name_end + 1;
    let name = &self.value[start..name_end];
    // SAFETY: a scanned name starts and ends on UTF-8 boundaries.
    let name = unsafe { str::from_utf8_unchecked(name) };
    self.function_kind = FunctionKind::classify(name, name_flags);
    let is_url = self.function_kind == FunctionKind::Url;
    if is_url {
      let content_start = self.skip_white_space(open_end);
      if !matches!(
        self.value.get(content_start),
        Some(&C_QUOTATION_MARK | &C_APOSTROPHE)
      ) {
        let (kind, end, value_start, value_end, url_flags) = self.scan_url(start, content_start);
        let mut flags = name_flags;
        flags.merge(url_flags);
        self.scan_pos = end as Pos;
        return Token::with_flags(
          kind,
          Range::new(start as Pos, self.scan_pos),
          Range::new(value_start as Pos, value_end as Pos),
          flags,
        );
      }
    }
    self.scan_pos = open_end as Pos;
    Token::with_flags(
      TokenKind::Function,
      Range::new(start as Pos, self.scan_pos),
      Range::new(start as Pos, name_end as Pos),
      name_flags,
    )
  }

  fn scan_url(
    &self,
    start: usize,
    content_start: usize,
  ) -> (TokenKind, usize, usize, usize, TokenFlags) {
    let mut end = content_start;
    let mut flags = TokenFlags::ascii();
    'scan: loop {
      // Scan short runs with a bounded scalar loop before falling back to
      // the bulk search, matching the short-string strategy in scan_string.
      let short_end = end.saturating_add(32).min(self.value.len());
      while end < short_end {
        let byte = self.value[end];
        if byte == C_RIGHT_PARENTHESIS {
          return (TokenKind::Url, end + 1, content_start, end, flags);
        }
        if is_white_space(byte) {
          let content_end = end;
          let close = self.skip_white_space(end);
          if self.value.get(close) == Some(&C_RIGHT_PARENTHESIS) {
            return (TokenKind::Url, close + 1, content_start, content_end, flags);
          }
          // CSS Syntax §4.3.6: EOF ends a url-token rather than making it bad.
          if close == self.value.len() {
            return (TokenKind::Url, close, content_start, content_end, flags);
          }
          return self.scan_bad_url(start, close, content_start, flags);
        }
        if byte == 0 {
          flags.mark_null();
        } else if !byte.is_ascii() {
          flags.mark_non_ascii();
        }
        if byte == C_QUOTATION_MARK
          || byte == C_APOSTROPHE
          || byte == C_LEFT_PARENTHESIS
          || is_non_printable(byte)
        {
          return self.scan_bad_url(start, end, content_start, flags);
        }
        if byte == C_REVERSE_SOLIDUS {
          flags.mark_escape();
          if self.value.get(end + 1).is_some_and(|next| !next.is_ascii()) {
            flags.mark_non_ascii();
          }
          if self.is_valid_escape_at(end) {
            end = self.scan_escape(end);
          } else if self
            .value
            .get(end + 1)
            .is_some_and(|next| is_new_line(*next))
          {
            end += 2;
            if self.value.get(end - 1) == Some(&C_CARRIAGE_RETURN)
              && self.value.get(end) == Some(&C_LINE_FEED)
            {
              end += 1;
            }
          } else {
            return self.scan_bad_url(start, end, content_start, flags);
          }
        } else {
          end += self.utf8_width_at(end);
        }
      }
      if end == self.value.len() {
        return (
          TokenKind::Url,
          self.value.len(),
          content_start,
          self.value.len(),
          flags,
        );
      }
      // Bulk search: the closing parenthesis is almost always the next byte
      // that needs attention, so find it with a vectorized search and then
      // verify the skipped run. Any byte before it that requires per-byte
      // handling (whitespace, quote, parenthesis, escape, or non-printable)
      // hands control back to the scalar loop at that exact position.
      let rest = &self.value[end..];
      let close_rel = memchr::memchr(C_RIGHT_PARENTHESIS, rest).unwrap_or(rest.len());
      let segment = &rest[..close_rel];
      if !segment.is_ascii() {
        flags.mark_non_ascii();
      }
      let bad_rel = segment.iter().position(|byte| {
        *byte <= C_SPACE
          || *byte == C_QUOTATION_MARK
          || *byte == C_APOSTROPHE
          || *byte == C_LEFT_PARENTHESIS
          || *byte == C_REVERSE_SOLIDUS
          || *byte == 0x7F
      });
      if let Some(offset) = bad_rel {
        end += offset;
        continue 'scan;
      }
      end += close_rel;
      if close_rel == rest.len() {
        return (
          TokenKind::Url,
          self.value.len(),
          content_start,
          self.value.len(),
          flags,
        );
      }
      return (TokenKind::Url, end + 1, content_start, end, flags);
    }
  }

  fn scan_bad_url(
    &self,
    _start: usize,
    mut end: usize,
    content_start: usize,
    mut flags: TokenFlags,
  ) -> (TokenKind, usize, usize, usize, TokenFlags) {
    loop {
      let short_end = end.saturating_add(32).min(self.value.len());
      while end < short_end {
        let byte = self.value[end];
        if byte == 0 {
          flags.mark_null();
        } else if !byte.is_ascii() {
          flags.mark_non_ascii();
        }
        if byte == C_RIGHT_PARENTHESIS {
          end += 1;
          return (TokenKind::BadUrl, end, content_start, end, flags);
        }
        if byte == C_REVERSE_SOLIDUS {
          flags.mark_escape();
          if self.value.get(end + 1).is_some_and(|next| !next.is_ascii()) {
            flags.mark_non_ascii();
          }
          if self.is_valid_escape_at(end) {
            end = self.scan_escape(end);
          } else if self
            .value
            .get(end + 1)
            .is_some_and(|next| is_new_line(*next))
          {
            end += 2;
            if self.value.get(end - 1) == Some(&C_CARRIAGE_RETURN)
              && self.value.get(end) == Some(&C_LINE_FEED)
            {
              end += 1;
            }
          } else {
            end += 1;
          }
        } else {
          end += self.utf8_width_at(end);
        }
      }
      if end == self.value.len() {
        break;
      }
      // Bulk search: skip ordinary content with a vectorized search for the
      // next closing parenthesis or escape.
      let rest = &self.value[end..];
      let rel = memchr2(C_RIGHT_PARENTHESIS, C_REVERSE_SOLIDUS, rest).unwrap_or(rest.len());
      let segment = &rest[..rel];
      if memchr::memchr(b'\0', segment).is_some() {
        flags.mark_null();
      }
      if !segment.is_ascii() {
        flags.mark_non_ascii();
      }
      end += rel;
      // end now points at a closing parenthesis, escape, or EOF. The scalar
      // loop handles it with the original per-byte logic.
    }
    (TokenKind::BadUrl, end, content_start, end, flags)
  }

  fn scan_numeric(&self, start: usize) -> (TokenKind, usize, usize, usize, TokenFlags) {
    let end = self.scan_number_end(start);
    if self.value.get(end) == Some(&C_PERCENTAGE) {
      return (
        TokenKind::Percentage,
        end + 1,
        start,
        end + 1,
        TokenFlags::ascii(),
      );
    }
    if self.starts_ident_at(end) {
      let (end, flags) = self.scan_name_with_flags(end);
      return (TokenKind::Dimension, end, start, end, flags);
    }
    (TokenKind::Number, end, start, end, TokenFlags::ascii())
  }

  #[inline]
  fn scan_number_end(&self, start: usize) -> usize {
    let mut end = start;
    if matches!(self.value.get(end), Some(&C_PLUS_SIGN | &C_HYPHEN_MINUS)) {
      end += 1;
    }
    while self.value.get(end).is_some_and(|byte| is_digit(*byte)) {
      end += 1;
    }
    if self.value.get(end) == Some(&C_FULL_STOP)
      && self.value.get(end + 1).is_some_and(|byte| is_digit(*byte))
    {
      end += 1;
      while self.value.get(end).is_some_and(|byte| is_digit(*byte)) {
        end += 1;
      }
    }
    if matches!(self.value.get(end), Some(&C_LOWER_E | &C_UPPER_E)) {
      let exponent_start = end;
      let mut exponent_end = end + 1;
      if matches!(
        self.value.get(exponent_end),
        Some(&C_PLUS_SIGN | &C_HYPHEN_MINUS)
      ) {
        exponent_end += 1;
      }
      if self
        .value
        .get(exponent_end)
        .is_some_and(|byte| is_digit(*byte))
      {
        end = exponent_end + 1;
        while self.value.get(end).is_some_and(|byte| is_digit(*byte)) {
          end += 1;
        }
      } else {
        end = exponent_start;
      }
    }
    end
  }

  #[inline]
  fn skip_white_space(&self, mut position: usize) -> usize {
    while self
      .value
      .get(position)
      .is_some_and(|byte| is_white_space(*byte))
    {
      position += 1;
    }
    position
  }

  #[inline]
  fn scan_plain_ascii_name(&self, position: usize) -> usize {
    self.scan_ascii_name_prefix(position).0
  }

  #[inline]
  fn scan_ascii_name_prefix(&self, mut position: usize) -> (usize, Option<u8>) {
    let mut rest = self.value.get(position..).unwrap_or_default();
    while let Some((block, tail)) = rest.split_first_chunk::<16>() {
      let bytes = Simd::from_array(*block);
      let lowercase = bytes | Simd::splat(0x20);
      let letters = (lowercase - Simd::splat(b'a')).simd_le(Simd::splat(25));
      let digits = (bytes - Simd::splat(b'0')).simd_le(Simd::splat(9));
      let valid = letters
        | digits
        | bytes.simd_eq(Simd::splat(C_LOW_LINE))
        | bytes.simd_eq(Simd::splat(C_HYPHEN_MINUS));
      // Valid lanes cannot reduce the position of the first non-name byte.
      let first_invalid = valid.select(Simd::splat(16), ASCII_NAME_LANES).reduce_min() as usize;
      if first_invalid < 16 {
        return (position + first_invalid, Some(block[first_invalid]));
      }
      position += 16;
      rest = tail;
    }
    for (offset, &byte) in rest.iter().enumerate() {
      if !PLAIN_ASCII_NAME_BYTE[byte as usize] {
        return (position + offset, Some(byte));
      }
    }
    (position + rest.len(), None)
  }

  #[inline]
  fn raw_name_needs_tokenizer(&self, position: usize) -> bool {
    self
      .value
      .get(position)
      .is_some_and(|byte| *byte == 0 || *byte == C_REVERSE_SOLIDUS || !byte.is_ascii())
  }

  #[inline]
  fn scan_raw_numeric_end(&self, start: usize) -> Option<usize> {
    // Two letters after a digit start a unit (e.g. 1em or 2px), never
    // an exponent. Leave any trailing whitespace for the trivia scanner.
    match &self.value[start..] {
      [b'0'..=b'9', next, ..] if is_white_space(*next) => return Some(start + 1),
      [b'0'..=b'9', a, b, ..] if a.is_ascii_alphabetic() && b.is_ascii_alphabetic() => {
        let end = self.scan_plain_ascii_name(start + 3);
        return (!self.raw_name_needs_tokenizer(end)).then_some(end);
      }
      _ => {}
    }
    let end = self.scan_number_end(start);
    if self.value.get(end) == Some(&C_PERCENTAGE) {
      return Some(end + 1);
    }
    if self.starts_ident_at(end) {
      let name_end = self.scan_plain_ascii_name(end);
      if name_end == end || self.raw_name_needs_tokenizer(name_end) {
        return None;
      }
      return Some(name_end);
    }
    if self.raw_name_needs_tokenizer(end) {
      return None;
    }
    Some(end)
  }

  #[inline]
  fn scan_name(&self, position: usize) -> usize {
    self.scan_name_impl(position, false).0
  }

  #[inline]
  fn scan_name_with_flags(&self, position: usize) -> (usize, TokenFlags) {
    let (end, flags, _) = self.scan_name_impl(position, true);
    (end, flags)
  }

  #[inline]
  fn scan_name_impl(&self, start: usize, track_flags: bool) -> (usize, TokenFlags, Option<u8>) {
    let (position, next) = self.scan_ascii_name_prefix(start);
    if matches!(next, Some(0 | C_REVERSE_SOLIDUS | 0x80..=u8::MAX)) {
      // Continue at the first special byte; the ASCII run needs no flags.
      let (end, flags) = self.scan_name_non_plain(position, track_flags);
      return (end, flags, self.value.get(end).copied());
    }
    (position, TokenFlags::ascii(), next)
  }

  #[cold]
  fn scan_name_non_plain(&self, mut position: usize, track_flags: bool) -> (usize, TokenFlags) {
    let bytes = self.value;
    let mut flags = TokenFlags::ascii();
    while position < bytes.len() {
      while position < bytes.len() {
        let byte = bytes[position];
        if PLAIN_ASCII_NAME_BYTE[byte as usize] {
          position += 1;
        } else if byte == 0 {
          if track_flags {
            flags.mark_null();
          }
          position += 1;
        } else {
          break;
        }
      }
      if position == bytes.len() {
        break;
      }

      let byte = bytes[position];
      if byte == C_REVERSE_SOLIDUS {
        if self.is_valid_escape_at(position) {
          if track_flags {
            flags.mark_escape();
            if bytes.get(position + 1).is_some_and(|next| !next.is_ascii()) {
              flags.mark_non_ascii();
            }
          }
          position = self.scan_escape(position);
        } else {
          break;
        }
      } else if byte.is_ascii() {
        break;
      } else {
        if track_flags {
          flags.mark_non_ascii();
        }
        position += self.utf8_width_at(position);
      }
    }
    (position, flags)
  }

  #[inline]
  fn starts_ident_at(&self, position: usize) -> bool {
    let Some(byte) = self.value.get(position).copied() else {
      return false;
    };
    match byte {
      C_HYPHEN_MINUS => match self.value.get(position + 1).copied() {
        Some(next) => {
          is_name_start_byte(next)
            || next == C_HYPHEN_MINUS
            || self.is_valid_escape_at(position + 1)
        }
        None => false,
      },
      C_REVERSE_SOLIDUS => self.is_valid_escape_at(position),
      _ => is_name_start_byte(byte),
    }
  }

  #[inline]
  fn starts_number_at(&self, position: usize) -> bool {
    let Some(first) = self.value.get(position).copied() else {
      return false;
    };
    let second = self.value.get(position + 1).copied();
    let third = self.value.get(position + 2).copied();
    match first {
      C_PLUS_SIGN | C_HYPHEN_MINUS => {
        second.is_some_and(is_digit) || (second == Some(C_FULL_STOP) && third.is_some_and(is_digit))
      }
      C_FULL_STOP => second.is_some_and(is_digit),
      _ => is_digit(first),
    }
  }

  #[inline]
  fn is_valid_escape_at(&self, position: usize) -> bool {
    self.value.get(position) == Some(&C_REVERSE_SOLIDUS)
      && self
        .value
        .get(position + 1)
        .is_some_and(|byte| !is_new_line(*byte))
  }

  #[inline]
  fn scan_escape(&self, position: usize) -> usize {
    debug_assert!(self.is_valid_escape_at(position));
    let mut end = position + 1;
    if self.value[end].is_ascii_hexdigit() {
      let mut digits = 0;
      while end < self.value.len() && digits < 6 && self.value[end].is_ascii_hexdigit() {
        end += 1;
        digits += 1;
      }
      if self
        .value
        .get(end)
        .is_some_and(|byte| is_white_space(*byte))
      {
        end += 1;
        if self.value.get(end - 1) == Some(&C_CARRIAGE_RETURN)
          && self.value.get(end) == Some(&C_LINE_FEED)
        {
          end += 1;
        }
      }
      return end;
    }
    end + self.utf8_width_at(end)
  }

  #[inline]
  fn utf8_width_at(&self, position: usize) -> usize {
    let byte = self.value[position];
    if byte < 0x80 {
      1
    } else if byte < 0xE0 {
      2
    } else if byte < 0xF0 {
      3
    } else {
      4
    }
  }
}

/// How much of a possible declaration can be resolved without speculation.
pub(crate) enum DeclarationPreparation {
  /// A generic declaration with no dependency events before its terminator.
  Flat { end: Pos },
  /// The name identifies a custom property. Its value still needs parsing.
  Custom,
  /// Keep the rule alternative alive. Do not retry a failed flat scan before
  /// the first position past its bailout byte.
  Candidate { flat_probe_blocked_until: Pos },
}

/// The single forward stream used by dependency extraction.
///
/// The stream owns the scanner, buffered lookahead, and the rule alternative
/// events without cloning the lexer for every decision. Special
/// parsers use the same stream through `next_parser_token`, so consuming a
/// subgrammar never creates a second scanner over the source.
///
/// The source cursor is strictly one-directional:
///
/// ```text
/// Lexer::scan_pos         farthest tokenized position, only advances
/// TokenStream::consumed   semantic position of the currently selected grammar
/// buffered lookahead      tokens scanned but not yet consumed
/// ```
///
/// `next` consumes from the buffer first and only calls `lexer.next_token`
/// when the buffer is empty; it never moves the scanner backwards, so every
/// source range is tokenized at most once. A speculative declaration consumes
/// tokens immediately; a surviving rule can replay its saved semantic events
/// after declaration effects are rolled back. The source scanner never rewinds.
pub(crate) struct TokenStream<'a, 's> {
  lexer: &'a mut Lexer<'s>,
  consumed: Pos,
  buffered: VecDeque<BufferedToken>,
  value_state: GenericValueScanState,
  at_rule_state: GenericValueScanState,
  pub(crate) block_item: Option<BlockItemCandidates>,
  rule_events: Vec<BufferedToken>,
  function_kind: FunctionKind,
}

/// The raw scanner can save selector events without dispatching them through
/// declaration semantics. Syntax still advances on the same component stack.
struct BlockItemScan<'a> {
  candidate: &'a mut BlockItemCandidates,
  events: &'a mut Vec<BufferedToken>,
}

impl std::ops::Deref for BlockItemScan<'_> {
  type Target = BlockItemCandidates;

  fn deref(&self) -> &Self::Target {
    self.candidate
  }
}

impl std::ops::DerefMut for BlockItemScan<'_> {
  fn deref_mut(&mut self) -> &mut Self::Target {
    self.candidate
  }
}

/// While ambiguous, syntax and raw value scanning use the same component stack.
#[inline]
fn value_is_nested(state: &ComponentValues, candidate: &Option<BlockItemScan<'_>>) -> bool {
  candidate
    .as_ref()
    .map_or_else(|| state.is_nested(), |candidate| candidate.is_nested())
}

#[inline]
fn value_expects(
  state: &ComponentValues,
  candidate: &Option<BlockItemScan<'_>>,
  kind: TokenKind,
) -> bool {
  candidate
    .as_ref()
    .map_or_else(|| state.expects(kind), |candidate| candidate.expects(kind))
}

#[inline]
fn note_opaque_value(candidate: &mut Option<BlockItemScan<'_>>) {
  if let Some(candidate) = candidate {
    candidate.opaque_value();
  }
}

#[inline]
fn observe_opaque_value(
  candidate: &mut Option<BlockItemScan<'_>>,
  kind: TokenKind,
  start: usize,
  end: usize,
  source: &[u8],
  leading: Trivia,
  function: FunctionKind,
) {
  if let Some(candidate) = candidate {
    let range = Range::new(start as Pos, end as Pos);
    let value_range = if kind == TokenKind::Function {
      Range::new(start as Pos, end as Pos - 1)
    } else {
      range
    };
    let token = Token::with_flags(kind, range, value_range, TokenFlags::ascii());
    candidate.observe(token, source);
    if candidate.preserve_selector_tokens() {
      candidate.events.push(BufferedToken::new(
        TokenWithTrivia { token, leading },
        function,
      ));
    }
  }
}

pub(crate) type GenericValueScanState = ComponentValues;

#[derive(Debug, Clone, Copy)]
struct GenericValueScanOptions {
  keep_comments: bool,
  preserve_strings: bool,
  preserve_delimiters: bool,
  track_local_functions: bool,
  property: Option<PropertyKind>,
  stop_at_top_level_left_curly: bool,
  allow_flat_scan: bool,
}

/// Classification shared by tokenization, raw scanning and semantic parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FunctionKind {
  Other,
  Url,
  ImageSet,
  Layer,
  Supports,
  PaletteMix,
  Var,
  Local,
  Global,
  Dashed,
}

impl FunctionKind {
  #[inline]
  fn classify(name: &str, flags: TokenFlags) -> Self {
    let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
    let normalized = if flags.has_escape() {
      decode_css_keyword(name, &mut lowercase)
    } else {
      lowercase_ascii_keyword(name, &mut lowercase)
    };
    match normalized {
      Some("url") => Self::Url,
      Some("image-set") => Self::ImageSet,
      Some("layer") => Self::Layer,
      Some("supports") => Self::Supports,
      Some("palette-mix") => Self::PaletteMix,
      Some("var") => Self::Var,
      Some("local") => Self::Local,
      Some("global") => Self::Global,
      Some(name) if strip_vendor_prefix(name) == Some("image-set") => Self::ImageSet,
      _ if name.starts_with("--") => Self::Dashed,
      _ => Self::Other,
    }
  }

  #[inline]
  fn is_url_dependency(self) -> bool {
    matches!(self, Self::Url | Self::ImageSet)
  }

  #[inline]
  fn is_dependency(self) -> bool {
    matches!(
      self,
      Self::Url | Self::ImageSet | Self::PaletteMix | Self::Var | Self::Dashed
    )
  }

  #[inline]
  pub(crate) const fn tracks_balanced_function(self) -> bool {
    matches!(
      self,
      Self::Url | Self::ImageSet | Self::Layer | Self::Supports | Self::PaletteMix
    )
  }
}

/// Compact metadata shared by lookahead, raw scanning and rule replay.
/// Trivia endpoints coincide with the token start and are reconstructed on use.
#[derive(Debug, Clone, Copy)]
struct BufferedToken {
  token: Token,
  leading_start: Pos,
  first_comment_start: Pos,
  has_whitespace: bool,
  function: FunctionKind,
}

impl BufferedToken {
  fn new(item: TokenWithTrivia, function: FunctionKind) -> Self {
    debug_assert_eq!(item.leading.end, item.token.range.start);
    debug_assert_eq!(item.leading.range.end, item.token.range.start);
    Self {
      token: item.token,
      leading_start: item.leading.range.start,
      first_comment_start: item.leading.first_comment_start.unwrap_or(Pos::MAX),
      has_whitespace: item.leading.has_white_space,
      function,
    }
  }

  #[inline]
  fn into_item(self) -> TokenWithTrivia {
    TokenWithTrivia {
      token: self.token,
      leading: Trivia {
        range: Range::new(self.leading_start, self.token.range.start),
        end: self.token.range.start,
        first_comment_start: (self.first_comment_start != Pos::MAX)
          .then_some(self.first_comment_start),
        has_white_space: self.has_whitespace,
      },
    }
  }
}

#[inline(always)]
fn never_fast_forward_candidate(_: &str) -> bool {
  false
}

impl<'a, 's> TokenStream<'a, 's> {
  pub(crate) fn from_lexer(lexer: &'a mut Lexer<'s>) -> Self {
    Self {
      lexer,
      consumed: 0,
      buffered: VecDeque::new(),
      value_state: GenericValueScanState::default(),
      at_rule_state: GenericValueScanState::default(),
      block_item: None,
      rule_events: Vec::new(),
      function_kind: FunctionKind::Other,
    }
  }

  #[inline(always)]
  pub(crate) fn next(&mut self, keep_comments: bool) -> TokenWithTrivia {
    let token = if let Some(token) = self.buffered.pop_front() {
      token
    } else {
      self.read_significant(keep_comments)
    };
    debug_assert!(
      token.token.range.start >= self.consumed,
      "token range starts before consumed_pos: {:?} < {}",
      token.token.range,
      self.consumed
    );
    if let Some(candidate) = &mut self.block_item
      && !matches!(candidate.progress, BlockItemProgress::Finished(_))
    {
      candidate.observe(token.token, self.lexer.value);
      if candidate.retain_rule_event(token.token.kind) {
        self.rule_events.push(token);
      }
    }
    self.function_kind = token.function;
    self.consumed = token.token.range.end;
    debug_assert!(
      self.consumed <= self.lexer.scan_pos(),
      "consumed_pos ({}) exceeded scan_pos ({})",
      self.consumed,
      self.lexer.scan_pos()
    );
    token.into_item()
  }

  #[inline]
  pub(crate) fn function_kind(&self) -> FunctionKind {
    self.function_kind
  }

  #[inline(always)]
  pub(crate) fn next_with_progress(
    &mut self,
    keep_comments: bool,
  ) -> (TokenWithTrivia, BlockItemProgress) {
    let token = self.next(keep_comments);
    (token, self.block_item_progress())
  }

  #[inline(always)]
  pub(crate) fn block_item_progress(&self) -> BlockItemProgress {
    self
      .block_item
      .as_ref()
      .map_or(BlockItemProgress::Continue, |candidate| candidate.progress)
  }

  /// Resolve a declaration prefix without advancing beyond the name.
  /// The caller must have no outstanding lookahead after the identifier.
  #[inline]
  fn probe_declaration(
    &self,
    colon: Pos,
    custom: bool,
    flat: bool,
    track_local_functions: bool,
  ) -> DeclarationPreparation {
    if (!custom && !flat) || self.byte_at(colon) != Some(C_COLON) {
      return DeclarationPreparation::Candidate {
        flat_probe_blocked_until: 0,
      };
    }
    if flat {
      match self
        .lexer
        .scan_flat_value(colon as usize + 1, !track_local_functions)
      {
        Ok(end) => return DeclarationPreparation::Flat { end: end as Pos },
        Err(bail_pos) if !custom => {
          return DeclarationPreparation::Candidate {
            flat_probe_blocked_until: (bail_pos as Pos).saturating_add(1),
          };
        }
        Err(_) => {}
      }
    }
    DeclarationPreparation::Custom
  }

  /// Called immediately after consuming the identifier of a block item.
  #[inline]
  pub(crate) fn prepare_declaration_after_ident(
    &mut self,
    colon: Pos,
    custom: bool,
    flat: bool,
    track_local_functions: bool,
  ) -> DeclarationPreparation {
    if !self.buffered.is_empty() {
      return DeclarationPreparation::Candidate {
        flat_probe_blocked_until: 0,
      };
    }
    let result = self.probe_declaration(colon, custom, flat, track_local_functions);
    if let DeclarationPreparation::Flat { end } = result {
      debug_assert!(self.block_item.is_none());
      debug_assert_eq!(self.lexer.scan_pos(), self.consumed);
      // Leave the terminator for the caller to consume.
      self.lexer.scan_pos = end;
      self.consumed = end;
    }
    result
  }

  /// Consume an effect-free terminator immediately after committing a flat value.
  #[inline]
  pub(crate) fn consume_flat_declaration_semicolon(&mut self) -> bool {
    debug_assert!(self.buffered.is_empty() && self.block_item.is_none());
    debug_assert_eq!(self.lexer.scan_pos(), self.consumed);
    debug_assert!(!self.value_is_nested());
    if self.byte_at(self.consumed) != Some(C_SEMICOLON) {
      return false;
    }

    self.consumed += 1;
    self.lexer.scan_pos = self.consumed;
    self.lexer.function_kind = FunctionKind::Other;
    self.function_kind = FunctionKind::Other;
    true
  }

  /// Keep the test stream's peek-based interface without consuming the name.
  #[cfg(feature = "testing")]
  pub(crate) fn prepare_declaration(
    &mut self,
    ident: Token,
    custom: bool,
    flat: bool,
    track_local_functions: bool,
  ) -> (bool, Pos) {
    if self.buffered.len() != 1 {
      return (false, 0);
    }
    match self.probe_declaration(ident.range.end, custom, flat, track_local_functions) {
      DeclarationPreparation::Candidate {
        flat_probe_blocked_until,
      } => (false, flat_probe_blocked_until),
      _ => {
        let colon = self.read_significant(false);
        debug_assert_eq!(colon.token.kind, TokenKind::Colon);
        self.buffered.push_back(colon);
        (true, 0)
      }
    }
  }

  pub(crate) fn begin_block_item(
    &mut self,
    first: TokenWithTrivia,
    custom: bool,
    has_mode: bool,
    flat_probe_blocked_until: Pos,
  ) {
    // The name was consumed before either grammar was active. Keep its
    // trivia for replay if the selector wins in CSS Modules mode.
    debug_assert_eq!(first.token.kind, TokenKind::Ident);
    if has_mode {
      self
        .rule_events
        .push(BufferedToken::new(first, self.function_kind));
    }
    self.block_item = Some(BlockItemCandidates::after_ident(
      custom,
      has_mode,
      flat_probe_blocked_until,
    ));
  }

  /// Select the semantic result without re-tokenizing the source. A declaration
  /// is already consumed; only a surviving rule alternative needs its events.
  pub(crate) fn finish_block_item(&mut self) -> BlockItemKind {
    let candidate = self.block_item.take().expect("an active block item");
    let BlockItemProgress::Finished(selected) = candidate.progress else {
      unreachable!("the block item has been resolved");
    };
    match selected {
      BlockItemKind::Declaration => {}
      BlockItemKind::Rule => {
        self.consumed = self
          .rule_events
          .first()
          .expect("a rule has a prefix")
          .token
          .range
          .start;
        for event in self.rule_events.drain(..).rev() {
          self.buffered.push_front(event);
        }
        self.reset_value_scan_states();
      }
      BlockItemKind::Invalid => {
        let boundary = *self
          .rule_events
          .last()
          .expect("an invalid item ends at a boundary");
        self.consumed = boundary.token.range.start;
        self.buffered.push_front(boundary);
        self.reset_value_scan_states();
      }
    }
    self.rule_events.clear();
    selected
  }

  pub(crate) fn reset_value_scan_states(&mut self) {
    self.value_state = GenericValueScanState::default();
  }

  pub(crate) fn value_is_nested(&self) -> bool {
    self.value_state.is_nested()
      || self
        .block_item
        .as_ref()
        .is_some_and(BlockItemCandidates::is_nested)
  }

  /// Consume the next parser token while folding comments into its leading
  /// trivia. This is the equivalent of the old isolated cursor's behavior,
  /// but it advances the main stream and therefore preserves one scanner
  /// ownership for all subgrammars.
  #[inline]
  pub(crate) fn next_parser_token(&mut self) -> TokenWithTrivia {
    let mut item = self.next(true);
    if item.token.kind != TokenKind::Comment {
      return item;
    }

    let start = item.leading.range.start;
    let first_comment_start = item
      .leading
      .first_comment_start
      .or(Some(item.token.range.start));
    let mut has_white_space = item.leading.has_white_space;
    loop {
      item = self.next(true);
      has_white_space |= item.leading.has_white_space;
      if item.token.kind == TokenKind::Comment {
        continue;
      }
      let end = item.leading.end;
      item.leading = Trivia {
        range: Range::new(start, end),
        end,
        first_comment_start,
        has_white_space,
      };
      return item;
    }
  }

  #[inline]
  pub(crate) fn peek(&mut self, keep_comments: bool) -> TokenWithTrivia {
    if self.buffered.is_empty() {
      let item = self.read_significant(keep_comments);
      self.buffered.push_back(item);
    }
    self
      .buffered
      .front()
      .expect("peek must buffer an item before reading the front")
      .into_item()
  }

  /// Peek the next parser token (folding comments into its leading trivia)
  /// without consuming it or any preceding comments. The stream state is
  /// unchanged: `next` later returns the same tokens in the same order.
  #[inline]
  pub(crate) fn peek_parser_token(&mut self) -> TokenWithTrivia {
    self.peek(true);
    let mut leading_start = None;
    let mut first_comment_start = None;
    let mut has_white_space = false;
    let mut index = 0usize;
    loop {
      if index == self.buffered.len() {
        let item = self.read_significant(true);
        self.buffered.push_back(item);
      }
      let item = self.buffered[index].into_item();
      leading_start.get_or_insert(item.leading.range.start);
      has_white_space |= item.leading.has_whitespace();
      if matches!(item.token.kind, TokenKind::Comment | TokenKind::BadComment) {
        first_comment_start.get_or_insert(item.token.range.start);
        index += 1;
        continue;
      }

      let end = item.leading.end;
      let mut result = item;
      result.leading = Trivia {
        range: Range::new(leading_start.unwrap_or(end), end),
        end,
        first_comment_start: first_comment_start.or(item.leading.first_comment_start),
        has_white_space,
      };
      return result;
    }
  }

  /// Peek at the next significant token, leaving any skipped comments in
  /// the buffer for `next` to consume in source order.
  #[inline]
  pub(crate) fn peek_significant_skipping_comments(
    &mut self,
    keep_comments: bool,
  ) -> TokenWithTrivia {
    self.peek(keep_comments);
    for item in &self.buffered {
      if !matches!(item.token.kind, TokenKind::Comment | TokenKind::BadComment) {
        return item.into_item();
      }
    }
    loop {
      let item = self.read_significant(keep_comments);
      self.buffered.push_back(item);
      if !matches!(item.token.kind, TokenKind::Comment | TokenKind::BadComment) {
        return item.into_item();
      }
    }
  }

  #[inline]
  fn probe_lexer(&self) -> Lexer<'s> {
    Lexer {
      value: self.lexer.value,
      scan_pos: self.lexer.scan_pos,
      function_kind: self.lexer.function_kind,
    }
  }

  #[inline]
  fn next_probe_token(probe: &mut Lexer<'s>, keep_comments: bool) -> (Token, FunctionKind) {
    loop {
      let token = probe.next_token();
      if token.kind == TokenKind::WhiteSpace {
        continue;
      }
      if !keep_comments && matches!(token.kind, TokenKind::Comment | TokenKind::BadComment) {
        continue;
      }
      return (token, probe.function_kind);
    }
  }

  /// Inspect the next token kind that `next(keep_comments)` would return
  /// without mutating the stream buffer or lexer scan position.
  pub(crate) fn peek_next_kind(&self, keep_comments: bool) -> TokenKind {
    if let Some(front) = self.buffered.front() {
      return front.token.kind;
    }
    let mut probe = self.probe_lexer();
    Self::next_probe_token(&mut probe, keep_comments).0.kind
  }

  /// Inspect the `nth` non-comment significant token without mutating the
  /// stream buffer or lexer scan position, so callers that choose not to
  /// consume the token do not interfere with fast-forward scanning.
  pub(crate) fn peek_nth_significant_skipping_comments(&self, nth: usize) -> (Token, FunctionKind) {
    let mut seen = 0;
    for item in &self.buffered {
      if !matches!(item.token.kind, TokenKind::Comment | TokenKind::BadComment) {
        if seen == nth || item.token.kind == TokenKind::Eof {
          return (item.token, item.function);
        }
        seen += 1;
      }
    }
    let mut probe = self.probe_lexer();
    loop {
      let (token, function) = Self::next_probe_token(&mut probe, false);
      if seen == nth || token.kind == TokenKind::Eof {
        return (token, function);
      }
      seen += 1;
    }
  }

  /// The position of the next yet-untokenized source byte. The buffer may
  /// still hold tokens; callers must drain `next` before fast-forwarding.
  #[inline]
  #[allow(clippy::fn_params_excessive_bools)]
  pub(crate) fn fast_forward_generic_value_if_buffer_empty<F, C>(
    &mut self,
    keep_comments: bool,
    preserve_strings: bool,
    preserve_delimiters: bool,
    track_local_functions: bool,
    mut is_candidate: F,
    mut is_comment_candidate: C,
  ) where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    if !self.buffered.is_empty() {
      return;
    }
    let candidate = self.lexer.fast_forward_generic_value(
      &mut self.value_state,
      GenericValueScanOptions {
        keep_comments,
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
        property: None,
        stop_at_top_level_left_curly: false,
        allow_flat_scan: false,
      },
      &mut is_candidate,
      &mut is_comment_candidate,
      None,
      self.block_item.as_mut().map(|candidate| BlockItemScan {
        candidate,
        events: &mut self.rule_events,
      }),
    );
    self.finish_value_fast_forward(candidate);
  }

  #[inline]
  pub(crate) fn fast_forward_generic_value_without_candidates_if_buffer_empty(
    &mut self,
    preserve_strings: bool,
    preserve_delimiters: bool,
    track_local_functions: bool,
  ) {
    if !self.buffered.is_empty() {
      return;
    }
    let candidate = self.lexer.fast_forward_generic_value(
      &mut self.value_state,
      GenericValueScanOptions {
        keep_comments: false,
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
        property: None,
        stop_at_top_level_left_curly: false,
        allow_flat_scan: true,
      },
      never_fast_forward_candidate,
      never_fast_forward_candidate,
      None,
      self.block_item.as_mut().map(|candidate| BlockItemScan {
        candidate,
        events: &mut self.rule_events,
      }),
    );
    self.finish_value_fast_forward(candidate);
  }

  #[inline]
  #[allow(clippy::fn_params_excessive_bools)]
  pub(crate) fn fast_forward_at_rule_if_buffer_empty<F, C>(
    &mut self,
    keep_comments: bool,
    preserve_strings: bool,
    preserve_delimiters: bool,
    track_local_functions: bool,
    mut is_candidate: F,
    mut is_comment_candidate: C,
  ) where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    if !self.buffered.is_empty() {
      return;
    }
    let candidate = self.lexer.fast_forward_generic_value(
      &mut self.at_rule_state,
      GenericValueScanOptions {
        keep_comments,
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
        property: None,
        stop_at_top_level_left_curly: true,
        allow_flat_scan: false,
      },
      &mut is_candidate,
      &mut is_comment_candidate,
      None,
      None,
    );
    self.finish_value_fast_forward(candidate);
  }

  #[inline]
  pub(crate) fn reset_at_rule_scan_state(&mut self) {
    self.at_rule_state = GenericValueScanState::default();
  }

  #[inline]
  #[allow(clippy::fn_params_excessive_bools)]
  pub(crate) fn fast_forward_special_value_if_buffer_empty(
    &mut self,
    keep_comments: bool,
    preserve_strings: bool,
    preserve_delimiters: bool,
    track_local_functions: bool,
    property: PropertyKind,
    icss_symbols: Option<&FxHashSet<&str>>,
  ) {
    if !self.buffered.is_empty() {
      return;
    }
    let candidate = self.lexer.fast_forward_generic_value(
      &mut self.value_state,
      GenericValueScanOptions {
        keep_comments,
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
        property: Some(property),
        stop_at_top_level_left_curly: false,
        allow_flat_scan: false,
      },
      never_fast_forward_candidate,
      is_css_modules_pure_magic_comment,
      icss_symbols,
      self.block_item.as_mut().map(|candidate| BlockItemScan {
        candidate,
        events: &mut self.rule_events,
      }),
    );
    self.finish_value_fast_forward(candidate);
  }

  #[inline]
  fn finish_value_fast_forward(&mut self, candidate: Option<BufferedToken>) {
    let Some(candidate) = candidate else {
      self.consumed = self.lexer.scan_pos();
      return;
    };
    debug_assert_eq!(candidate.token.range.end, self.lexer.scan_pos());
    self.consumed = candidate.token.range.start;
    self.buffered.push_back(candidate);
  }

  #[inline]
  pub(crate) fn fast_forward_selector_if_buffer_empty<F, C>(
    &mut self,
    square_depth: &mut u32,
    keep_comments: bool,
    has_mode: bool,
    is_ident_candidate: F,
    is_comment_candidate: C,
  ) -> bool
  where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    if !self.buffered.is_empty() {
      return false;
    }
    if *square_depth == 0 {
      let scan_pos = self.lexer.scan_pos();
      let Some(next) = self.lexer.byte_at(scan_pos) else {
        return false;
      };
      if matches!(
        next,
        b'"' | b'\'' | b'(' | b')' | b'{' | b'}' | b',' | b';' | b'@'
      ) || (has_mode && matches!(next, b'.' | b'#' | b':'))
      {
        return false;
      }

      // A raw scan has a fixed call/setup cost. Keep short, dense
      // selector fragments on the regular tokenizer path and only
      // enter the scanner when it can skip a useful run. Comments and
      // attributes are exceptions because their contents are opaque.
      let mut probe = scan_pos;
      while probe - scan_pos < 4 {
        let Some(byte) = self.lexer.byte_at(probe) else {
          return false;
        };
        if matches!(byte, b'/' | b'[') {
          break;
        }
        if probe != scan_pos
          && (matches!(
            byte,
            b'"' | b'\'' | b'(' | b')' | b'{' | b'}' | b',' | b';' | b'@'
          ) || (has_mode && matches!(byte, b'.' | b'#' | b':')))
        {
          return false;
        }
        probe += 1;
      }
    }
    let invalidates_composes = self.lexer.fast_forward_selector(
      square_depth,
      keep_comments,
      has_mode,
      is_ident_candidate,
      is_comment_candidate,
    );
    self.consumed = self.lexer.scan_pos();
    invalidates_composes
  }

  /// Skip a balanced delimiter run without manufacturing tokens. The opening
  /// token must already be consumed, and no further tokens may be buffered.
  ///
  /// On success `consumed` is advanced to the end of the closing token and
  /// the full range is returned. On failure (`None`) the lexer position is
  /// unchanged so the caller can re-tokenize the region normally.
  pub(crate) fn fast_forward(&mut self, end: TokenKind) -> Option<Range> {
    if !self.buffered.is_empty() {
      return None;
    }
    let old_scan_pos = self.lexer.scan_pos();
    let old_consumed = self.consumed;
    let range = self.lexer.fast_forward(end)?;
    self.consumed = range.end;
    debug_assert!(old_scan_pos <= self.lexer.scan_pos());
    debug_assert!(old_consumed <= self.consumed);
    debug_assert!(self.consumed <= self.lexer.scan_pos());
    Some(range)
  }

  /// The farthest position consumed by `next`. This is the current semantic
  /// position of the dependency scanner.
  #[inline]
  pub(crate) fn consumed_pos(&self) -> Pos {
    self.consumed
  }

  #[inline]
  pub(crate) fn lexer(&self) -> &Lexer<'s> {
    self.lexer
  }

  #[inline]
  pub(crate) fn lexer_mut(&mut self) -> &mut Lexer<'s> {
    self.lexer
  }

  #[inline]
  pub(crate) fn source_end(&self) -> Pos {
    self.lexer.source_end()
  }

  #[inline(always)]
  pub(crate) fn byte_at(&self, position: Pos) -> Option<u8> {
    self.lexer.byte_at(position)
  }

  #[inline]
  pub(crate) fn slice(&self, start: Pos, end: Pos) -> Option<&'s str> {
    self.lexer.slice(start, end)
  }

  #[inline(always)]
  pub(crate) fn slice_trusted(&self, start: Pos, end: Pos) -> &'s str {
    self.lexer.slice_trusted(start, end)
  }

  #[inline(always)]
  fn read_significant(&mut self, keep_comments: bool) -> BufferedToken {
    let start = self.lexer.scan_pos();
    let mut position = start as usize;
    let mut first_comment_start = Pos::MAX;
    let mut has_white_space = false;
    let token = loop {
      if let Some(kind) = self
        .lexer
        .value
        .get(position)
        .and_then(|byte| SIMPLE_TOKEN_START[*byte as usize])
      {
        if kind == TokenKind::WhiteSpace {
          has_white_space = true;
          position = self.lexer.skip_white_space(position + 1);
          continue;
        }

        let end = position as Pos + 1;
        self.lexer.scan_pos = end;
        self.lexer.function_kind = FunctionKind::Other;
        let range = Range::new(position as Pos, end);
        break Token::new(kind, range, range);
      }

      self.lexer.scan_pos = position as Pos;
      let token = self.lexer.next_token();
      debug_assert_eq!(token.range.start as usize, position);
      if !keep_comments && matches!(token.kind, TokenKind::Comment | TokenKind::BadComment) {
        if first_comment_start == Pos::MAX {
          first_comment_start = token.range.start;
        }
        position = token.range.end as usize;
        continue;
      }
      break token;
    };
    BufferedToken {
      token,
      leading_start: start,
      first_comment_start,
      has_whitespace: has_white_space,
      function: self.lexer.function_kind,
    }
  }
}

pub fn is_new_line(c: u8) -> bool {
  c == C_LINE_FEED || c == C_CARRIAGE_RETURN || c == C_FORM_FEED
}

#[inline]
fn kind_to_right(byte: u8) -> TokenKind {
  match byte {
    C_RIGHT_PARENTHESIS => TokenKind::RightParenthesis,
    C_RIGHT_SQUARE => TokenKind::RightSquareBracket,
    C_RIGHT_CURLY => TokenKind::RightCurlyBracket,
    _ => unreachable!("fast_forward only sees closing bracket bytes"),
  }
}

pub fn is_space(c: u8) -> bool {
  c == C_TAB || c == C_SPACE
}

pub fn is_white_space(c: u8) -> bool {
  is_new_line(c) || is_space(c)
}

pub fn is_digit(c: u8) -> bool {
  c.is_ascii_digit()
}

#[inline]
fn is_url_or_image_set_before_paren(prefix: &[u8]) -> bool {
  let Some(&last) = prefix.last() else {
    return false;
  };
  match last | 0x20 {
    b'l' => prefix.len() >= 3 && prefix[prefix.len() - 3..].eq_ignore_ascii_case(b"url"),
    b't' => prefix.len() >= 9 && prefix[prefix.len() - 9..].eq_ignore_ascii_case(b"image-set"),
    _ => false,
  }
}

#[inline]
fn is_name_start_byte(c: u8) -> bool {
  c == 0 || c == C_LOW_LINE || c.is_ascii_alphabetic() || !c.is_ascii()
}

#[inline]
fn is_non_printable(c: u8) -> bool {
  matches!(c, 0x00..=0x08 | 0x0B | 0x0E..=0x1F | 0x7F)
}
