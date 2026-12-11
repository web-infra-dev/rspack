use smallvec::SmallVec;

use super::{LexDependencies, ident_like_range, is_ascii_keyword, state::ScanContext};
use crate::{
  HandleWarning, Pos,
  dependency_types::{Range, Warning, WarningKind},
  lexer::{Token, TokenFlags, TokenKind, TokenStream},
};

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub(super) fn lex_composes(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    local_classes: SmallVec<[&'s str; 2]>,
    start: Pos,
  ) -> Option<()> {
    let colon = stream.peek_significant_skipping_comments(true).token;
    if colon.kind != TokenKind::Colon {
      return Some(());
    }
    stream.next_parser_token();
    let mut replacement_end = colon.range.end;
    loop {
      let first = stream.peek_significant_skipping_comments(true).token;
      if first.kind == TokenKind::Eof {
        break;
      }
      if first.kind == TokenKind::RightCurlyBracket {
        break;
      }
      if first.kind == TokenKind::Semicolon {
        stream.next_parser_token();
        replacement_end = first.range.end;
        break;
      }

      let mut item_start = first.range.start;
      let mut item_end = item_start;
      let mut names: SmallVec<[&'s str; 2]> = SmallVec::new();
      let mut has_from = false;
      let mut delimiter = first;
      loop {
        if matches!(
          delimiter.kind,
          TokenKind::Comma | TokenKind::Semicolon | TokenKind::RightCurlyBracket
        ) {
          break;
        }

        if delimiter.kind == TokenKind::Function {
          let fn_name = stream.slice(delimiter.range.start, delimiter.range.end)?;
          let is_global = fn_name.eq_ignore_ascii_case("global(");
          let is_local = !is_global && fn_name.eq_ignore_ascii_case("local(");
          if is_global || is_local {
            let fn_start = delimiter.range.start;
            stream.next_parser_token();
            let name_token = stream.next_parser_token().token;
            let Some(name_range) = ident_like_range(name_token) else {
              self.handle_warning.handle_warning(Warning {
                range: Range::new(
                  name_token.range.start,
                  name_token
                    .range
                    .start
                    .saturating_add(2)
                    .min(stream.source_end()),
                ),
                kind: WarningKind::Unexpected {
                  message: "Expected ident during parsing of 'composes'",
                },
              });
              return Some(());
            };
            let right_parenthesis = stream.peek_significant_skipping_comments(true).token;
            if right_parenthesis.kind != TokenKind::RightParenthesis {
              self.handle_warning.handle_warning(Warning {
                range: Range::new(right_parenthesis.range.start, right_parenthesis.range.end),
                kind: WarningKind::Unexpected {
                  message: "Expected ')' during parsing of 'composes'",
                },
              });
              return Some(());
            }
            stream.next_parser_token();
            let fn_end = right_parenthesis.range.end;
            let name = stream.slice(name_range.start, name_range.end)?;
            if is_global {
              if !names.is_empty() {
                self.dependency_context.push_composes(
                  local_classes.iter().copied(),
                  std::mem::take(&mut names),
                  None,
                  false,
                  Range::new(item_start, item_end),
                );
              }
              item_end = fn_end;
              self.dependency_context.push_composes(
                local_classes.iter().copied(),
                std::iter::once(name),
                Some("global"),
                true,
                Range::new(fn_start, fn_end),
              );
            } else {
              if names.is_empty() {
                item_start = fn_start;
              }
              names.push(name);
              item_end = fn_end;
            }
            delimiter = stream.peek_significant_skipping_comments(true).token;
            continue;
          }
        }

        let Some(name_range) = ident_like_range(delimiter) else {
          let name_start = delimiter.range.start;
          self.handle_warning.handle_warning(Warning {
            range: Range::new(
              name_start,
              name_start.saturating_add(2).min(stream.source_end()),
            ),
            kind: WarningKind::Unexpected {
              message: "Expected ident during parsing of 'composes'",
            },
          });
          return Some(());
        };
        let ident = stream.slice(name_range.start, name_range.end)?;
        if !names.is_empty() && ident.eq_ignore_ascii_case("from") {
          stream.next_parser_token();
          let path = stream.peek_significant_skipping_comments(true).token;
          if matches!(
            path.kind,
            TokenKind::QuotedString | TokenKind::Ident | TokenKind::Function
          ) {
            let path_range = if path.kind == TokenKind::Function {
              path.value_range
            } else {
              path.range
            };
            item_end = path_range.end;
            let from_is_global = path.kind == TokenKind::Ident
              && is_ascii_keyword(stream.slice(path_range.start, path_range.end)?, "global");
            self.dependency_context.push_composes(
              local_classes.iter().copied(),
              std::mem::take(&mut names),
              Some(stream.slice(path_range.start, path_range.end)?),
              from_is_global,
              Range::new(item_start, item_end),
            );
            has_from = true;
            stream.next_parser_token();
            delimiter = stream.peek_significant_skipping_comments(true).token;
            break;
          }
          names.push(ident);
          item_end = name_range.end;
          delimiter = path;
          continue;
        }
        if names.is_empty() {
          item_start = name_range.start;
        }
        names.push(ident);
        item_end = name_range.end;
        stream.next_parser_token();
        delimiter = stream.peek_significant_skipping_comments(true).token;
      }

      if has_from {
        if delimiter.kind == TokenKind::Comma {
          stream.next_parser_token();
          replacement_end = delimiter.range.end;
          continue;
        }
        if delimiter.kind == TokenKind::Semicolon {
          stream.next_parser_token();
          replacement_end = delimiter.range.end;
          break;
        }
        if delimiter.kind == TokenKind::RightCurlyBracket {
          replacement_end = item_end;
          break;
        }
        replacement_end = item_end;
        break;
      }

      if delimiter.kind == TokenKind::Comma {
        if !names.is_empty() {
          self.dependency_context.push_composes(
            local_classes.iter().copied(),
            names,
            None,
            false,
            Range::new(item_start, item_end),
          );
        }
        stream.next_parser_token();
        replacement_end = delimiter.range.end;
        continue;
      }

      if delimiter.kind == TokenKind::Semicolon {
        if !names.is_empty() {
          self.dependency_context.push_composes(
            local_classes.iter().copied(),
            names,
            None,
            false,
            Range::new(item_start, item_end),
          );
        }
        stream.next_parser_token();
        replacement_end = delimiter.range.end;
        break;
      }

      if delimiter.kind == TokenKind::RightCurlyBracket {
        if !names.is_empty() {
          self.dependency_context.push_composes(
            local_classes.iter().copied(),
            names,
            None,
            false,
            Range::new(item_start, item_end),
          );
        }
        replacement_end = item_end;
        break;
      }

      // An invalid token was encountered after a name.  The next loop
      // iteration would produce the same warning, but keeping the
      // cursor at that token preserves the legacy recovery point.
      self.handle_warning.handle_warning(Warning {
        range: Range::new(
          delimiter.range.start,
          delimiter
            .range
            .start
            .saturating_add(2)
            .min(stream.source_end()),
        ),
        kind: WarningKind::Unexpected {
          message: "Expected ident during parsing of 'composes'",
        },
      });
      return Some(());
    }
    self.push_empty_replace(Range::new(start, replacement_end));
    // This subgrammar consumes its own semicolon; synchronize through the
    // same boundary handler used by the outer parser before the next item.
    let end = stream.consumed_pos();
    if end > 0 && stream.byte_at(end - 1) == Some(b';') {
      let range = Range::new(end - 1, end);
      self.handle_recovery_boundary(
        stream,
        Token::with_flags(TokenKind::Semicolon, range, range, TokenFlags::ascii()),
      )?;
    }
    // A final composition may omit its semicolon before the closing brace.
    self.declaration.reset();
    self.set_scan_context(stream, ScanContext::BlockItem);
    Some(())
  }
}
