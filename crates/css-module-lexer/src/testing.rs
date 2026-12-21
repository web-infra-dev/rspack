//! Internal test support for `css-module-lexer`.

use crate::{Lexer, Pos, Range, TokenKind, TokenWithTrivia};

pub struct TokenStream<'a, 's>(crate::lexer::TokenStream<'a, 's>);

impl<'a, 's> TokenStream<'a, 's> {
  pub fn from_lexer(lexer: &'a mut Lexer<'s>) -> Self {
    Self(crate::lexer::TokenStream::from_lexer(lexer))
  }

  pub fn next(&mut self, keep_comments: bool) -> TokenWithTrivia {
    self.0.next(keep_comments)
  }

  pub fn next_parser_token(&mut self) -> TokenWithTrivia {
    self.0.next_parser_token()
  }

  pub fn peek_significant_skipping_comments(&mut self, keep_comments: bool) -> TokenWithTrivia {
    self.0.peek_significant_skipping_comments(keep_comments)
  }

  #[allow(clippy::fn_params_excessive_bools)]
  pub fn fast_forward_generic_value_if_buffer_empty<F, C>(
    &mut self,
    keep_comments: bool,
    preserve_strings: bool,
    preserve_delimiters: bool,
    track_local_functions: bool,
    is_candidate: F,
    is_comment_candidate: C,
  ) where
    F: FnMut(&str) -> bool,
    C: FnMut(&str) -> bool,
  {
    self.0.fast_forward_generic_value_if_buffer_empty(
      keep_comments,
      preserve_strings,
      preserve_delimiters,
      track_local_functions,
      is_candidate,
      is_comment_candidate,
    );
  }

  pub fn fast_forward(&mut self, end: TokenKind) -> Option<Range> {
    self.0.fast_forward(end)
  }

  pub fn consumed_pos(&self) -> Pos {
    self.0.consumed_pos()
  }

  pub fn scan_pos(&self) -> Pos {
    self.0.lexer().scan_pos()
  }

  pub fn byte_at(&self, position: Pos) -> Option<u8> {
    self.0.byte_at(position)
  }
}
