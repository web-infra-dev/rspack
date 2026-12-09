use smallvec::SmallVec;

use super::{LexDependencies, is_close_token, is_open_token, trivia_only};
use crate::{
  HandleWarning, Pos,
  css_syntax::is_css_white_space_char,
  dependency_types::{
    Dependency, DependencyContext, DependencyListRange, Range, ValueAtRuleImportItem, Warning,
    WarningKind,
  },
  lexer::{Token, TokenKind, TokenStream},
};

/// Token-aligned split of an import item by a top-level colon or `as` ident.
/// Names are delimited by the surrounding significant tokens, so comments and
/// whitespace at the split points stay out of the names.
#[derive(Debug, Clone, Copy)]
struct ValueAtRuleSplit {
  split: Pos,
  end: Pos,
  prev_end: Pos,
  next_start: Option<Pos>,
}

/// Streaming state for a single `@value` at-rule. Tokens are consumed one at a
/// time, including optional outer parentheses around import item lists, without
/// re-tokenizing or retaining an inter-rule side table.
struct ValueAtRuleStream<'s> {
  input: &'s str,
  depth: u32,
  in_paren_list: bool,
  params_end: Pos,
  first_significant: Option<(Pos, Pos)>,
  significant_count: u32,
  first_colon: Option<ValueAtRuleSplit>,
  first_colon_tokens_after: u32,
  item_start: Option<Pos>,
  item_end: Pos,
  item_colon: Option<ValueAtRuleSplit>,
  item_as: Option<ValueAtRuleSplit>,
  last_significant: Option<Token>,
  penultimate_significant: Option<Token>,
  from_pos: Option<Pos>,
  from_prev_end: Option<Pos>,
  items: SmallVec<[ValueAtRuleImportItem<'s>; 4]>,
}

impl<'s> ValueAtRuleStream<'s> {
  fn new(input: &'s str) -> Self {
    Self {
      input,
      depth: 0,
      in_paren_list: false,
      params_end: 0,
      first_significant: None,
      significant_count: 0,
      first_colon: None,
      first_colon_tokens_after: 0,
      item_start: None,
      item_end: 0,
      item_colon: None,
      item_as: None,
      last_significant: None,
      penultimate_significant: None,
      from_pos: None,
      from_prev_end: None,
      items: SmallVec::new(),
    }
  }

  fn reset_item(&mut self) {
    self.item_start = None;
    self.item_colon = None;
    self.item_as = None;
  }

  fn push(&mut self, context: &mut DependencyContext<'s>, token: Token) {
    if matches!(token.kind, TokenKind::Comment | TokenKind::BadComment) {
      self.params_end = token.range.end;
      return;
    }
    self.params_end = token.range.end;
    if self.first_significant.is_none() {
      self.first_significant = Some((token.range.start, token.range.end));
    }
    self.significant_count += 1;
    let had_first_colon = self.first_colon.is_some();
    let opens_paren_list =
      self.depth == 0 && self.item_start.is_none() && token.kind == TokenKind::LeftParenthesis;

    self.depth = (self.depth + u32::from(is_open_token(token.kind)))
      .saturating_sub(u32::from(is_close_token(token.kind)));
    let closes_paren_list =
      self.in_paren_list && self.depth == 0 && token.kind == TokenKind::RightParenthesis;
    if opens_paren_list {
      self.in_paren_list = true;
    }
    let at_top = self.depth == 0;
    let in_item_level = at_top || (self.in_paren_list && self.depth == 1);
    let is_ident = token.kind == TokenKind::Ident;
    if is_ident && self.significant_count > 1 {
      context.push_value_at_rule_identifier(token.range);
    }
    let text = if is_ident {
      self
        .input
        .get(token.range.start as usize..token.range.end as usize)
        .unwrap_or("")
    } else {
      ""
    };
    if at_top {
      if token.kind == TokenKind::Colon && self.first_colon.is_none() {
        self.first_colon = Some(ValueAtRuleSplit {
          split: token.range.start,
          end: token.range.end,
          prev_end: self
            .last_significant
            .map_or(token.range.start, |previous| previous.range.end),
          next_start: None,
        });
      }
      if is_ident
        && text.eq_ignore_ascii_case("from")
        && let Some(previous) = self.last_significant
      {
        let gap = self
          .input
          .get(previous.range.end as usize..token.range.start as usize)
          .unwrap_or("");
        if trivia_only(gap) {
          self.from_pos = Some(token.range.start);
          self.from_prev_end = Some(previous.range.end);
        }
      }
      self.penultimate_significant = self.last_significant;
      self.last_significant = Some(token);
    }
    if had_first_colon {
      self.first_colon_tokens_after += 1;
    }

    if opens_paren_list {
      return;
    }
    if closes_paren_list {
      self.in_paren_list = false;
      self.finish_item(self.item_end);
      self.reset_item();
      return;
    }

    if in_item_level {
      let prev_end = if self.item_start.is_some() {
        self.item_end
      } else {
        token.range.start
      };
      if token.kind == TokenKind::Colon && self.item_colon.is_none() {
        self.item_colon = Some(ValueAtRuleSplit {
          split: token.range.start,
          end: token.range.end,
          prev_end,
          next_start: None,
        });
      }
      if is_ident && text.eq_ignore_ascii_case("as") {
        self.item_as = Some(ValueAtRuleSplit {
          split: token.range.start,
          end: token.range.end,
          prev_end,
          next_start: None,
        });
      }
    }

    if token.kind == TokenKind::Comma && in_item_level {
      self.finish_item(self.item_end);
      self.reset_item();
    } else {
      if self.item_start.is_none() {
        self.item_start = Some(token.range.start);
      }
      self.item_end = token.range.end;
      if let Some(split) = self.item_colon.as_mut()
        && split.next_start.is_none()
        && split.split != token.range.start
      {
        split.next_start = Some(token.range.start);
      }
      if let Some(split) = self.item_as.as_mut()
        && split.next_start.is_none()
        && split.split != token.range.start
      {
        split.next_start = Some(token.range.start);
      }
    }
  }

  fn finish_item(&mut self, end: Pos) {
    let Some(item_start) = self.item_start.filter(|&start| start < end) else {
      return;
    };
    let item = self.build_item(item_start, end, self.item_colon, self.item_as);
    if !item.local_name().is_empty() || !item.import_name().is_empty() {
      self.items.push(item);
    }
  }

  fn build_item(
    &self,
    start: Pos,
    end: Pos,
    colon: Option<ValueAtRuleSplit>,
    as_split: Option<ValueAtRuleSplit>,
  ) -> ValueAtRuleImportItem<'s> {
    let slice = |a: Pos, b: Pos| -> &'s str {
      if a >= b {
        ""
      } else {
        &self.input[a as usize..b as usize]
      }
    };
    if let Some(split) = colon {
      return ValueAtRuleImportItem::new(
        slice(start, split.prev_end),
        split
          .next_start
          .map_or("", |next_start| slice(next_start, end)),
      );
    }
    if let Some(split) = as_split {
      let import_name = slice(start, split.prev_end);
      let local_name = split
        .next_start
        .map_or("", |next_start| slice(next_start, end));
      if !import_name.is_empty() && !local_name.is_empty() {
        return ValueAtRuleImportItem::new(local_name, import_name);
      }
    }
    let value = slice(start, end);
    ValueAtRuleImportItem::new(value, value)
  }

  /// Returns the last two significant tokens, or `None` if there are fewer
  /// than two.
  fn last_two(&self) -> Option<(Token, Token)> {
    Some((self.penultimate_significant?, self.last_significant?))
  }
}

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub(super) fn lex_icss_import(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let (start, end) = self.consume_icss_import_path(stream)?;
    let right_parenthesis = stream.next_parser_token().token;
    if right_parenthesis.kind != TokenKind::RightParenthesis {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(right_parenthesis.range.start, right_parenthesis.range.end),
        kind: WarningKind::Unexpected {
          message: "Expected ')' during parsing of ':import()'",
        },
      });
      return Some(());
    }
    self
      .dependency_context
      .push_dependency(Dependency::ICSSImportFrom {
        path: stream.slice(start, end)?,
      });
    let left_curly = stream.next_parser_token().token;
    if left_curly.kind != TokenKind::LeftCurlyBracket {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(left_curly.range.start, left_curly.range.end),
        kind: WarningKind::Unexpected {
          message: "Expected '{' during parsing of ':import()'",
        },
      });
      return Some(());
    }
    loop {
      let first = stream.next_parser_token().token;
      if first.kind == TokenKind::Eof {
        return None;
      }
      if first.kind == TokenKind::RightCurlyBracket {
        break;
      }
      let prop_start = first.range.start;
      let prop_end = self.consume_icss_export_prop(stream, first)?;
      let colon = stream.peek_significant_skipping_comments(true).token;
      if colon.kind != TokenKind::Colon {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(colon.range.start, colon.range.end),
          kind: WarningKind::Unexpected {
            message: "Expected ':' during parsing of ':import'",
          },
        });
        return Some(());
      }
      stream.next_parser_token();
      let value_start_token = stream.next_parser_token().token;
      if value_start_token.kind == TokenKind::Eof {
        return None;
      }
      let value_start = value_start_token.range.start;
      let value_end = self.consume_icss_value(stream, value_start_token)?;
      let delimiter = stream.next_parser_token().token;
      self
        .dependency_context
        .push_dependency(Dependency::ICSSImportValue {
          prop: stream
            .slice(prop_start, prop_end)?
            .trim_end_matches(is_css_white_space_char),
          value: stream
            .slice(value_start, value_end)?
            .trim_end_matches(is_css_white_space_char),
        });
      self.insert_icss_symbol(
        stream
          .slice(prop_start, prop_end)?
          .trim_end_matches(is_css_white_space_char),
      );
      if delimiter.kind == TokenKind::RightCurlyBracket {
        break;
      }
    }
    Some(())
  }

  fn consume_icss_import_path(&self, stream: &mut TokenStream<'_, 's>) -> Option<(Pos, Pos)> {
    let first = stream.next_parser_token().token;
    if first.kind == TokenKind::Eof {
      return None;
    }
    let start = first.range.start;
    let mut end = start;
    if first.kind == TokenKind::RightParenthesis {
      return Some((start, end));
    }
    end = first.range.end;
    loop {
      let token = stream.peek_significant_skipping_comments(true).token;
      if token.kind == TokenKind::Eof {
        return None;
      }
      if token.kind == TokenKind::RightParenthesis {
        return Some((start, end));
      }
      stream.next_parser_token();
      if first.kind != TokenKind::QuotedString {
        end = token.range.end;
      }
    }
  }

  fn consume_icss_export_prop(
    &self,
    stream: &mut TokenStream<'_, 's>,
    first: Token,
  ) -> Option<Pos> {
    if matches!(
      first.kind,
      TokenKind::Colon | TokenKind::RightCurlyBracket | TokenKind::Semicolon
    ) {
      return Some(first.range.start);
    }
    loop {
      let token = stream.peek_parser_token();
      if token.token.kind == TokenKind::Eof {
        return None;
      }
      if let Some(first_comment_start) = token.leading.first_comment_start {
        return Some(first_comment_start);
      }
      if matches!(
        token.token.kind,
        TokenKind::Colon | TokenKind::RightCurlyBracket | TokenKind::Semicolon
      ) {
        return Some(token.token.range.start);
      }
      stream.next_parser_token();
    }
  }

  fn consume_icss_value(&self, stream: &mut TokenStream<'_, 's>, first: Token) -> Option<Pos> {
    if matches!(
      first.kind,
      TokenKind::RightCurlyBracket | TokenKind::Semicolon
    ) {
      return Some(first.range.start);
    }
    loop {
      let token = stream.peek(true).token;
      if token.kind == TokenKind::Eof {
        return None;
      }
      if matches!(
        token.kind,
        TokenKind::RightCurlyBracket | TokenKind::Semicolon
      ) {
        return Some(token.range.start);
      }
      stream.next(true);
    }
  }

  pub(super) fn lex_value_at_rule(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
  ) -> Option<()> {
    let input = stream.slice_trusted(0, stream.source_end());
    let identifiers_checkpoint = self
      .dependency_context
      .value_at_rule_identifiers_checkpoint();
    let mut parser = ValueAtRuleStream::new(input);
    loop {
      let token = stream.next_parser_token().token;
      match token.kind {
        TokenKind::Eof => {
          self
            .dependency_context
            .truncate_value_at_rule_identifiers(identifiers_checkpoint);
          return None;
        }
        _ => {
          if token.kind == TokenKind::Semicolon && parser.depth == 0 {
            parser.params_end = token.range.start;
            break;
          }
          let depth_after = (parser.depth + u32::from(is_open_token(token.kind)))
            .saturating_sub(u32::from(is_close_token(token.kind)));
          if token.kind == TokenKind::RightCurlyBracket && depth_after == 0 {
            parser.params_end = token.range.start;
            break;
          }
          parser.push(&mut self.dependency_context, token);
        }
      }
    }
    let at_rule_end = parser.params_end.max(stream.consumed_pos());
    let import = parser.last_two().is_some_and(|(penultimate, last)| {
      penultimate.kind == TokenKind::Ident
        && parser
          .input
          .get(penultimate.range.start as usize..penultimate.range.end as usize)
          .is_some_and(|text| text.eq_ignore_ascii_case("from"))
        && parser.from_pos == Some(penultimate.range.start)
        && parser
          .input
          .get(penultimate.range.end as usize..last.range.start as usize)
          .is_some_and(trivia_only)
    });
    if import {
      self
        .dependency_context
        .truncate_value_at_rule_identifiers(identifiers_checkpoint);
      let (_, last) = parser
        .last_two()
        .expect("an import value must end with at least two tokens");
      let from = &parser.input[last.range.start as usize..last.range.end as usize];
      let item_end = parser.from_prev_end.unwrap_or(parser.item_end);
      parser.finish_item(item_end);
      if parser.items.is_empty() {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(start, at_rule_end),
          kind: WarningKind::Unexpected {
            message: "Broken '@value' at-rule",
          },
        });
      } else {
        self
          .dependency_context
          .push_dependency(Dependency::ICSSImportFrom { path: from });
        for item in &parser.items {
          self
            .dependency_context
            .push_dependency(Dependency::ICSSImportValue {
              prop: item.local_name(),
              value: item.import_name(),
            });
          self.insert_icss_symbol(item.local_name());
          self
            .dependency_context
            .push_dependency(Dependency::ICSSExportValue {
              prop: item.local_name(),
              value: item.local_name(),
              is_at_value: true,
              identifiers: DependencyListRange::from_bounds(0, 0),
            });
        }
      }
    } else {
      let local_name;
      let raw_start;
      let trim_value;
      let has_colon;
      if let Some(colon) = parser.first_colon {
        local_name = &parser.input[parser
          .first_significant
          .unwrap_or((colon.split, colon.split))
          .0 as usize..colon.prev_end as usize];
        raw_start = colon.end;
        trim_value = parser.first_colon_tokens_after > 0;
        has_colon = true;
      } else if let Some((first_start, first_end)) = parser.first_significant {
        local_name = &parser.input[first_start as usize..first_end as usize];
        raw_start = first_end;
        trim_value = parser.significant_count > 1;
        has_colon = false;
      } else {
        local_name = "";
        raw_start = parser.params_end;
        trim_value = false;
        has_colon = false;
      }
      let raw = &parser.input[raw_start as usize..parser.params_end as usize];
      let value = if trim_value {
        raw.trim_start_matches(is_css_white_space_char)
      } else {
        raw
      };
      let value_start = raw_start + (raw.len() - value.len()) as Pos;
      let value = if trim_value {
        value.trim_end_matches(is_css_white_space_char)
      } else {
        value
      };
      if local_name.is_empty() || (!has_colon && value.is_empty()) {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(start, at_rule_end),
          kind: WarningKind::Unexpected {
            message: "Broken '@value' at-rule",
          },
        });
      }
      if !local_name.is_empty() {
        let identifiers = self
          .dependency_context
          .finish_value_at_rule_identifiers(identifiers_checkpoint, value_start);
        self
          .dependency_context
          .push_dependency(Dependency::ICSSExportValue {
            prop: local_name,
            value,
            is_at_value: true,
            identifiers,
          });
        self.insert_icss_symbol(local_name);
      } else {
        self
          .dependency_context
          .truncate_value_at_rule_identifiers(identifiers_checkpoint);
      }
    }
    self
      .dependency_context
      .push_dependency(Dependency::Replace {
        content: "",
        range: Range::new(start, at_rule_end),
      });
    Some(())
  }

  pub(super) fn lex_icss_export(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let left_curly = stream.next_parser_token().token;
    if left_curly.kind != TokenKind::LeftCurlyBracket {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(left_curly.range.start, left_curly.range.end),
        kind: WarningKind::Unexpected {
          message: "Expected '{' during parsing of ':export'",
        },
      });
      return Some(());
    }
    loop {
      let first = stream.next_parser_token().token;
      if first.kind == TokenKind::Eof {
        return None;
      }
      if first.kind == TokenKind::RightCurlyBracket {
        break;
      }
      let prop_start = first.range.start;
      let prop_end = self.consume_icss_export_prop(stream, first)?;
      let colon = stream.peek_significant_skipping_comments(true).token;
      if colon.kind != TokenKind::Colon {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(colon.range.start, colon.range.end),
          kind: WarningKind::Unexpected {
            message: "Expected ':' during parsing of ':export'",
          },
        });
        return Some(());
      }
      stream.next_parser_token();
      let value_start_token = stream.next_parser_token().token;
      if value_start_token.kind == TokenKind::Eof {
        return None;
      }
      let value_start = value_start_token.range.start;
      let value_end = self.consume_icss_value(stream, value_start_token)?;
      let delimiter = stream.next_parser_token().token;
      let value = stream
        .slice(value_start, value_end)?
        .trim_end_matches(is_css_white_space_char);
      self
        .dependency_context
        .push_dependency(Dependency::ICSSExportValue {
          prop: stream
            .slice(prop_start, prop_end)?
            .trim_end_matches(is_css_white_space_char),
          value,
          is_at_value: false,
          identifiers: DependencyListRange::from_bounds(0, 0),
        });
      self.insert_icss_symbol(
        stream
          .slice(prop_start, prop_end)?
          .trim_end_matches(is_css_white_space_char),
      );
      if delimiter.kind == TokenKind::RightCurlyBracket {
        break;
      }
    }
    Some(())
  }
}
