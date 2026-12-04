use super::{
  LexDependencies,
  at_rules::{ImportDataLayer, ImportDataSupports, ImportPreludeNode},
  is_ascii_keyword, preceding_comment_range,
  properties::{
    PropertyKind, is_reserved_container_ident, is_reserved_counter_ident,
    is_reserved_counter_style_ident, is_reserved_grid_ident, is_reserved_view_transition_ident,
    normalize_keyword, parse_grid_template_area_ranges,
  },
  state::{
    BalancedItem, BalancedItemKind, DeclarationPhase, PureSelectorState, ScanContext, Scope,
  },
};
use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, dashed_ident_name, dashed_ident_name_start, decode_css_keyword,
  },
  dependency_types::{Dependency, LocalIdentKind, Range, UrlRangeKind, Warning, WarningKind},
  lexer::{FunctionKind, TokenFlags, TokenKind, TokenStream},
};

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub(super) fn lex_local_var(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let name_token = stream.next_parser_token().token;
    let start = name_token.range.start;
    let raw_name = stream.slice(start, name_token.range.end)?;
    let name_start = if name_token.kind == TokenKind::Ident {
      dashed_ident_name_start(raw_name)
    } else {
      None
    };
    let Some(name_start) = name_start else {
      self.handle_warning.handle_warning(Warning {
        kind: WarningKind::Unexpected {
          message: "Expected starts with '--' during parsing of 'var()'",
        },
        range: Range::new(start, (start + 2).min(name_token.range.end)),
      });
      return Some(());
    };
    let name = raw_name.get(name_start..)?;
    if name.is_empty() {
      return Some(());
    }
    let end = name_token.range.end;
    let next = stream.peek_significant_skipping_comments(true).token;
    let (from, from_is_global, from_end) = if next.kind == TokenKind::Ident
      && is_ascii_keyword(stream.slice(next.range.start, next.range.end)?, "from")
    {
      stream.next_parser_token();
      let path_token = stream.peek_significant_skipping_comments(true).token;
      let path_start = path_token.range.start;
      let path_end = path_token.range.end;
      if !matches!(path_token.kind, TokenKind::QuotedString | TokenKind::Ident) {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(path_start, path_end),
          kind: WarningKind::Unexpected {
            message: "Expected string or ident during parsing of 'var()'",
          },
        });
        return Some(());
      }
      stream.next_parser_token();
      let path = stream.slice(path_start, path_end)?;
      (
        Some(path),
        path_token.kind == TokenKind::Ident && is_ascii_keyword(path, "global"),
        path_end,
      )
    } else {
      (None, false, end)
    };
    self
      .dependency_context
      .push_dependency(Dependency::LocalVar {
        name,
        range: Range::new(start, end),
        from,
        from_is_global,
        from_end,
      });
    Some(())
  }

  pub(super) fn handle_url(
    &mut self,
    lexer: &mut Lexer<'s>,
    start: Pos,
    end: Pos,
    content_start: Pos,
    content_end: Pos,
    flags: TokenFlags,
  ) -> Option<()> {
    let value = lexer.slice(content_start, content_end)?;
    let can_be_dependency = match &self.scope {
      Scope::InAtImport(import_data) => !import_data.in_supports(),
      Scope::InBlock => true,
      _ => false,
    };
    let magic_comments = can_be_dependency
      .then(|| Self::magic_comments_before(lexer, start))
      .flatten();
    match self.scope {
      Scope::InAtImport(ref mut import_data) => {
        if import_data.in_supports() {
          return Some(());
        }
        if import_data.url.is_some() {
          self.handle_warning.handle_warning(Warning {
            range: Range::new(import_data.start, end),
            kind: WarningKind::DuplicateUrl {
              when: lexer.slice(import_data.start, end)?,
            },
          });
          return Some(());
        }
        import_data.prelude.push(ImportPreludeNode::Url {
          range: Range::new(start, end),
        });
        import_data.url = Some(value);
        import_data.url_flags = flags;
        import_data.url_range = Some(Range::new(start, end));
        import_data.magic_comments = magic_comments;
      }
      Scope::InBlock => {
        self.dependency_context.push_dependency(Dependency::Url {
          request: value,
          range: Range::new(start, end),
          kind: UrlRangeKind::Function,
          magic_comments,
        });
      }
      _ => {}
    }
    Some(())
  }

  pub(super) fn handle_string(
    &mut self,
    lexer: &mut Lexer<'s>,
    start: Pos,
    end: Pos,
    flags: TokenFlags,
  ) -> Option<()> {
    let inside_url = matches!(
      self.balanced.last(),
      Some(last) if matches!(last.kind, BalancedItemKind::Function(FunctionKind::Url))
    );
    let can_be_dependency = match &self.scope {
      Scope::InAtImport(import_data) => {
        !import_data.in_supports() && (inside_url || import_data.url.is_none())
      }
      Scope::InBlock => self
        .balanced
        .last()
        .is_some_and(|last| last.kind.is_url_like()),
      _ => false,
    };
    let mut magic_comments = can_be_dependency
      .then(|| Self::magic_comments_before(lexer, start))
      .flatten();
    if magic_comments.is_none()
      && let Some(range) = self.balanced.last().and_then(|item| item.magic_comments)
    {
      magic_comments = lexer.slice(range.start, range.end);
    }
    match self.scope {
      Scope::InAtImport(ref mut import_data) => {
        // Do not parse URLs in `supports(...)`.
        if import_data.in_supports() {
          return Some(());
        }
        // Do not parse other strings if we already have a URL.
        if !inside_url && import_data.url.is_some() {
          return Some(());
        }

        if inside_url && import_data.url.is_some() {
          self.handle_warning.handle_warning(Warning {
            range: Range::new(import_data.start, end),
            kind: WarningKind::DuplicateUrl {
              when: lexer.slice(import_data.start, end)?,
            },
          });
          return Some(());
        }

        let value = lexer.slice(start + 1, end - 1)?;
        import_data.url = Some(value);
        import_data.url_flags = flags;
        import_data.magic_comments = magic_comments;
        // For url("inside_url") url_range will determined in right_parenthesis
        if !inside_url {
          import_data.prelude.push(ImportPreludeNode::Url {
            range: Range::new(start, end),
          });
          import_data.url_range = Some(Range::new(start, end));
        }
      }
      Scope::InBlock => {
        if self.balanced.is_empty()
          && let Some(mode_data) = &self.mode_data
          && mode_data.is_property_local_mode()
          && matches!(
            self.declaration.kind,
            PropertyKind::GridTemplateLike | PropertyKind::GridTemplateAreas
          )
        {
          for range in parse_grid_template_area_ranges(lexer.slice(start + 1, end - 1)?, start + 1)
          {
            let name = lexer.slice(range.start, range.end)?;
            self.push_local_ident_decl(LocalIdentKind::Grid, name, range);
          }
        }
        let Some(last) = self.balanced.last() else {
          return Some(());
        };
        let kind = match last.kind {
          BalancedItemKind::Function(FunctionKind::Url) => UrlRangeKind::String,
          BalancedItemKind::Function(FunctionKind::ImageSet) => UrlRangeKind::Function,
          _ => return Some(()),
        };
        let value = lexer.slice(start + 1, end - 1)?;
        self.dependency_context.push_dependency(Dependency::Url {
          request: value,
          range: Range::new(start, end),
          kind,
          magic_comments,
        });
      }
      _ => {}
    }
    Some(())
  }

  pub(super) fn handle_semicolon(
    &mut self,
    lexer: &mut Lexer<'s>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    match self.scope {
      Scope::InAtImport(ref import_data) => {
        let Some(url) = import_data.url else {
          if let Some((name, name_range)) = import_data.prelude.icss_import_url() {
            self
              .dependency_context
              .push_dependency(Dependency::ICSSImportUrl {
                name,
                range: Range::new(import_data.start, end),
                name_range: *name_range,
              });
            self.scope = Scope::TopLevel;
            return Some(());
          }
          self.handle_warning.handle_warning(Warning {
            range: Range::new(import_data.start, end),
            kind: WarningKind::ExpectedUrl {
              when: lexer.slice(import_data.start, end)?,
            },
          });
          self.scope = Scope::TopLevel;
          return Some(());
        };
        let Some(url_range) = &import_data.url_range else {
          self.handle_warning.handle_warning(Warning {
            range: Range::new(start, end),
            kind: WarningKind::Unexpected {
              message: "Unexpected ';' during parsing of '@import url()'",
            },
          });
          self.scope = Scope::TopLevel;
          return Some(());
        };
        if let Some(range) = import_data.prelude.first_non_url_before(url_range) {
          self.handle_warning.handle_warning(Warning {
            range: *url_range,
            kind: WarningKind::ExpectedUrlBefore {
              when: lexer.slice(range.start, url_range.end)?,
            },
          });
          self.scope = Scope::TopLevel;
          return Some(());
        }
        let layer = match &import_data.layer {
          ImportDataLayer::None => None,
          ImportDataLayer::EndLayer { value, range } => {
            if url_range.start > range.start {
              self.handle_warning.handle_warning(Warning {
                range: *url_range,
                kind: WarningKind::ExpectedUrlBefore {
                  when: lexer.slice(range.start, url_range.end)?,
                },
              });
              self.scope = Scope::TopLevel;
              return Some(());
            }
            Some(*value)
          }
        };
        let supports = match &import_data.supports {
          ImportDataSupports::None => None,
          ImportDataSupports::InSupports => {
            self.handle_warning.handle_warning(Warning {
              range: Range::new(start, end),
              kind: WarningKind::Unexpected {
                message: "Unexpected ';' during parsing of 'supports()'",
              },
            });
            None
          }
          ImportDataSupports::EndSupports { value, range } => {
            if url_range.start > range.start {
              self.handle_warning.handle_warning(Warning {
                range: *url_range,
                kind: WarningKind::ExpectedUrlBefore {
                  when: lexer.slice(range.start, url_range.end)?,
                },
              });
              self.scope = Scope::TopLevel;
              return Some(());
            }
            Some(*value)
          }
        };
        if let Some(layer_range) = import_data.layer_range()
          && let Some(supports_range) = import_data.supports_range()
          && layer_range.start > supports_range.start
        {
          self.handle_warning.handle_warning(Warning {
            range: *layer_range,
            kind: WarningKind::ExpectedLayerBefore {
              when: lexer.slice(supports_range.start, layer_range.end)?,
            },
          });
          self.scope = Scope::TopLevel;
          return Some(());
        }
        let last_end = import_data
          .supports_range()
          .or_else(|| import_data.layer_range())
          .unwrap_or(url_range)
          .end;
        let media = self.get_media(lexer, last_end, start);
        self.dependency_context.push_import(
          url,
          Range::new(import_data.start, end),
          layer,
          supports,
          media,
          import_data.magic_comments,
        );
        self.scope = Scope::TopLevel;
      }
      Scope::AtImportInvalid | Scope::AtNamespaceInvalid => {
        self.scope = Scope::TopLevel;
      }
      Scope::InBlock => self.finish_property_value(lexer, end)?,
      Scope::TopLevel => {
        self.is_next_rule_prelude = true;
      }
    }
    Some(())
  }

  pub(super) fn handle_function(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let function = stream.function_kind();
    if self.mode_data.is_some()
      && matches!(self.scan_context, ScanContext::SpecialValue(prop) if prop.is_view_transition())
      && self.balanced.is_empty()
      && matches!(function, FunctionKind::Local | FunctionKind::Global)
    {
      let next = stream.peek_parser_token();
      if next.token.kind == TokenKind::Eof {
        return None;
      }
      self.push_empty_replace(Range::new(start, next.token.range.start));
      self.balanced.push(
        BalancedItem::new_pseudo_function(function, start, end),
        self.mode_data.as_mut(),
      );
      return Some(());
    }
    let mut item = BalancedItem::new_function(function, start, end);
    if function == FunctionKind::Url {
      item.magic_comments = preceding_comment_range(stream.slice_trusted(0, start));
    }
    let magic_comments = item.magic_comments;
    let at_top_level = self.balanced.is_empty();
    let at_import_top_level = matches!(self.scope, Scope::InAtImport(_)) && at_top_level;
    self.balanced.push(item, self.mode_data.as_mut());

    if let Scope::InAtImport(ref mut import_data) = self.scope {
      if at_import_top_level && function == FunctionKind::Url {
        import_data.prelude.push(ImportPreludeNode::Url {
          range: Range::new(start, end),
        });
        import_data.magic_comments =
          magic_comments.map(|range| stream.slice_trusted(range.start, range.end));
      } else if at_import_top_level && function == FunctionKind::Layer {
        import_data.prelude.push(ImportPreludeNode::Layer {
          range: Range::new(start, end),
        });
      } else if at_import_top_level && function == FunctionKind::Supports {
        import_data.prelude.push(ImportPreludeNode::Supports {
          range: Range::new(start, end),
        });
        import_data.supports = ImportDataSupports::InSupports;
      } else if at_import_top_level {
        import_data.prelude.push(ImportPreludeNode::Other {
          range: Range::new(start, end),
        });
      } else if function == FunctionKind::Supports {
        import_data.supports = ImportDataSupports::InSupports;
      }
    }

    if let Scope::InAtImport(ref mut import_data) = self.scope {
      let layer_end = at_import_top_level && function == FunctionKind::Layer;
      let supports_end = function == FunctionKind::Supports;
      if layer_end || supports_end {
        let Some(close) = stream.fast_forward(TokenKind::RightParenthesis) else {
          return Some(());
        };
        self.balanced.pop(self.mode_data.as_mut());
        if layer_end {
          import_data.layer = ImportDataLayer::EndLayer {
            value: stream.slice(end, close.end.saturating_sub(1))?,
            range: Range::new(start, close.end),
          };
        } else {
          import_data.supports = ImportDataSupports::EndSupports {
            value: stream.slice(end, close.end.saturating_sub(1))?,
            range: Range::new(start, close.end),
          };
        }
        return Some(());
      }
    }

    match function {
      FunctionKind::Var if self.is_active_local_mode() => {
        self.lex_local_var(stream)?;
      }
      FunctionKind::Dashed if self.is_active_local_mode() && end > start + 1 => {
        if let Some(ident_name) = dashed_ident_name(stream.slice(start, end - 1)?) {
          self.push_local_ident(
            LocalIdentKind::Function,
            ident_name,
            Range::new(start, end - 1),
          );
        }
      }
      FunctionKind::Inherit
        if matches!(self.scope, Scope::TopLevel | Scope::InBlock)
          && self.is_active_local_mode() =>
      {
        let next = stream.peek_significant_skipping_comments(true).token;
        if next.kind == TokenKind::Ident
          && let Some(ident) = stream.slice(next.range.start, next.range.end)
          && let Some(var_name) = dashed_ident_name(ident)
        {
          stream.next_parser_token();
          self.push_local_ident(LocalIdentKind::Var, var_name, next.range);
        }
      }
      FunctionKind::Other
        if self.scan_context == ScanContext::SpecialValue(PropertyKind::Counter)
          && at_top_level
          && self.is_active_local_mode() =>
      {
        let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
        if decode_css_keyword(stream.slice_trusted(start, end - 1), &mut normalized)
          == Some("reversed")
        {
          let next = stream.peek_significant_skipping_comments(true).token;
          if next.kind == TokenKind::Ident
            && let Some(ident) = stream.slice(next.range.start, next.range.end)
            && !self.contains_icss_symbol(ident)
            && !is_reserved_counter_ident(ident, next.flags)
          {
            stream.next_parser_token();
            self.push_local_ident_decl(LocalIdentKind::Counter, ident, next.range);
          }
        }
      }
      _ => {}
    }
    Some(())
  }

  pub(super) fn handle_ident(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
    flags: TokenFlags,
    is_important: bool,
  ) -> Option<()> {
    let ident = stream.slice_trusted(start, end);
    if is_important {
      return Some(());
    }
    if self.in_view_transition_selector() {
      if self.mode_data.is_some() {
        let is_icss = self.selector_square_depth == 0 && self.contains_icss_symbol(ident);
        if let Some(mode_data) = &mut self.mode_data {
          if mode_data.is_current_local_mode() {
            self
              .dependency_context
              .push_dependency(Dependency::LocalViewTransitionSelector {
                name: ident,
                range: Range::new(start, end),
                is_icss,
              });
            if mode_data.is_pure_mode() {
              mode_data.mark_pure_view_transition();
            }
          } else if is_icss {
            self
              .dependency_context
              .push_dependency(Dependency::ICSSSelectorSymbol {
                name: ident,
                range: Range::new(start, end),
              });
          }
        }
      }
      return Some(());
    }
    // ICSS references can also occur in selectors and at-rule preludes,
    // where the scope is not necessarily a declaration block.
    if matches!(self.scope, Scope::TopLevel | Scope::InBlock)
      && matches!(
        self.scan_context,
        ScanContext::Selector
          | ScanContext::ScopePrelude
          | ScanContext::GenericValue
          | ScanContext::SpecialValue(_)
          | ScanContext::AtRule(_)
      )
      && (!self.scan_context.scans_selectors() || self.selector_square_depth == 0)
      && self.contains_icss_symbol(ident)
    {
      self
        .dependency_context
        .push_dependency(Dependency::ICSSSymbol {
          name: ident,
          range: Range::new(start, end),
        });
      if matches!(self.scope, Scope::TopLevel)
        && let Some(mode_data) = &mut self.mode_data
      {
        mode_data.composes_local_classes.invalidate();
      }
      return Some(());
    }
    if self.in_semantic_function()
      && matches!(self.scope, Scope::TopLevel | Scope::InBlock)
      && self.is_active_local_mode()
      && let Some(last) = self.balanced.last_mut()
      && let BalancedItemKind::Function(function) = last.kind
      && function.is_semantic_value_function()
    {
      match function {
        FunctionKind::Style => {
          if !last.style_seen_colon()
            && let Some(name) = dashed_ident_name(ident)
          {
            self.push_local_ident(LocalIdentKind::Var, name, Range::new(start, end));
          }
        }
        FunctionKind::Anchored => {
          if let Some(name) = dashed_ident_name(ident) {
            self.push_local_ident(LocalIdentKind::PositionTry, name, Range::new(start, end));
          }
        }
        FunctionKind::Counter
        | FunctionKind::Counters
        | FunctionKind::TargetCounter
        | FunctionKind::TargetCounters => {
          let (name_arg, style_arg) = function
            .counter_arg_positions()
            .expect("counter functions define argument positions");
          let arg_index = last.arg_index();
          if arg_index == name_arg && !is_reserved_counter_ident(ident, flags) {
            self.push_local_ident(LocalIdentKind::Counter, ident, Range::new(start, end));
          } else if arg_index == style_arg && !is_reserved_counter_style_ident(ident, flags) {
            self.push_local_ident(LocalIdentKind::CounterStyle, ident, Range::new(start, end));
          }
        }
        FunctionKind::Anchor | FunctionKind::AnchorSize => {
          if last.arg_index() == 0
            && let Some(name) = dashed_ident_name(ident)
          {
            self.push_local_ident(LocalIdentKind::Anchor, name, Range::new(start, end));
          }
        }
        FunctionKind::Color => {
          if let Some(name) = dashed_ident_name(ident) {
            let next = stream.peek_significant_skipping_comments(true).token;
            let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
            let followed_by_from = next.kind == TokenKind::Ident
              && stream
                .slice(next.range.start, next.range.end)
                .is_some_and(|raw| {
                  normalize_keyword(raw, next.flags, &mut normalized) == Some("from")
                });
            if !followed_by_from {
              self.push_local_ident(LocalIdentKind::ColorProfile, name, Range::new(start, end));
            }
          }
        }
        FunctionKind::ColorMix | FunctionKind::PaletteMix => {
          let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
          if normalize_keyword(ident, flags, &mut normalized) == Some("in") {
            last.set_mix_after_in(true);
          } else if last.mix_after_in() {
            last.set_mix_after_in(false);
            if let Some(name) = dashed_ident_name(ident) {
              self.push_local_ident(LocalIdentKind::ColorProfile, name, Range::new(start, end));
            }
          } else if function == FunctionKind::PaletteMix
            && let Some(name) = dashed_ident_name(ident)
          {
            self.push_local_ident(LocalIdentKind::FontPalette, name, Range::new(start, end));
          }
        }
        _ => {}
      }
      return Some(());
    }
    match self.scope {
      Scope::InBlock => {
        let is_declaration_name = self.scan_context == ScanContext::DeclarationName;
        if is_declaration_name && self.declaration.kind != PropertyKind::Composes {
          return Some(());
        }
        let Some(mode_data) = &mut self.mode_data else {
          return Some(());
        };
        if self.scan_context.scans_selectors() && self.block_nesting_level == 0 {
          mode_data.composes_local_classes.invalidate();
        }
        if let ScanContext::SpecialValue(prop) = self.scan_context
          && let Some(kind) = prop.view_transition()
        {
          let in_mode_fn = self.balanced.len() == 1
            && self
              .balanced
              .last()
              .is_some_and(|item| item.kind.is_mode_function());
          let is_local = if in_mode_fn {
            mode_data.is_current_local_mode()
          } else {
            mode_data.is_property_local_mode()
          };
          if is_local
            && (self.balanced.is_empty() || in_mode_fn)
            && (in_mode_fn || !is_reserved_view_transition_ident(kind, ident, flags))
          {
            self
              .dependency_context
              .push_dependency(Dependency::LocalViewTransition {
                name: ident,
                range: Range::new(start, end),
              });
          }
          return Some(());
        }
        if mode_data.is_current_local_mode()
          && self
            .balanced
            .last()
            .is_some_and(|last| last.kind.is_mode_function())
          && ident.starts_with("--")
          && stream.peek_parser_token().token.kind == TokenKind::RightParenthesis
        {
          if let Some(name) = dashed_ident_name(stream.slice(start, end)?) {
            self.push_local_ident(LocalIdentKind::Function, name, Range::new(start, end));
          }
          return Some(());
        }
        if mode_data.is_property_local_mode()
          && matches!(self.scan_context, ScanContext::SpecialValue(_))
        {
          match (&mut self.declaration.phase, self.declaration.kind) {
            (DeclarationPhase::Animation(animation), _) => {
              // Not inside functions
              if self.balanced.is_empty() {
                animation.set_rename(stream.slice(start, end)?, flags, Range::new(start, end));
              }
              return Some(());
            }
            (DeclarationPhase::ListStyle(list_style), _) => {
              // Not inside functions
              if self.balanced.is_empty() {
                list_style.set_rename(stream.slice(start, end)?, flags, Range::new(start, end));
              }
              return Some(());
            }
            (DeclarationPhase::CounterStyleSystem { after_extends }, _) => {
              if self.balanced.is_empty() {
                let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
                if !*after_extends
                  && normalize_keyword(ident, flags, &mut normalized) == Some("extends")
                {
                  *after_extends = true;
                } else if std::mem::take(after_extends)
                  && !is_reserved_counter_style_ident(ident, flags)
                {
                  self.push_local_ident(
                    LocalIdentKind::CounterStyle,
                    ident,
                    Range::new(start, end),
                  );
                }
              }
              return Some(());
            }
            (DeclarationPhase::TimelineTrigger { seen_name }, _) => {
              if self.balanced.is_empty() {
                let range = Range::new(start, end);
                if let Some(name) = dashed_ident_name(ident) {
                  let is_decl = !*seen_name;
                  *seen_name = true;
                  let kind = if is_decl {
                    LocalIdentKind::Trigger
                  } else {
                    LocalIdentKind::Timeline
                  };
                  self.push_ident(kind, name, range, is_decl);
                } else if !*seen_name {
                  let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
                  if normalize_keyword(ident, flags, &mut normalized) == Some("none") {
                    *seen_name = true;
                  }
                }
              }
              return Some(());
            }
            (_, PropertyKind::CounterStyleFallback) => {
              if self.balanced.is_empty() && !is_reserved_counter_style_ident(ident, flags) {
                self.push_local_ident(LocalIdentKind::CounterStyle, ident, Range::new(start, end));
              }
              return Some(());
            }
            (_, PropertyKind::CounterStyleSpeakAs) => {
              if self.balanced.is_empty() {
                let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
                let is_speak_as_keyword = matches!(
                  normalize_keyword(ident, flags, &mut normalized),
                  Some("auto" | "bullets" | "numbers" | "words" | "spell-out")
                );
                if !is_speak_as_keyword && !is_reserved_counter_style_ident(ident, flags) {
                  self.push_local_ident(
                    LocalIdentKind::CounterStyle,
                    ident,
                    Range::new(start, end),
                  );
                }
              }
              return Some(());
            }
            (_, PropertyKind::Counter) => {
              if self.balanced.is_empty() && !is_reserved_counter_ident(ident, flags) {
                self.push_local_ident_decl(LocalIdentKind::Counter, ident, Range::new(start, end));
              }
              return Some(());
            }
            (_, PropertyKind::Container) => {
              if self.balanced.is_empty() && !is_reserved_container_ident(ident, flags) {
                self.push_local_ident_decl(
                  LocalIdentKind::Container,
                  ident,
                  Range::new(start, end),
                );
              }
              return Some(());
            }
            (
              _,
              PropertyKind::GridGeneric
              | PropertyKind::GridTemplateLike
              | PropertyKind::GridTemplateAreas,
            ) => {
              // Bracketed explicit lines can share an implicit line's name.
              if (self.balanced.is_empty()
                || matches!(self.balanced.last(), Some(last) if matches!(last.kind, BalancedItemKind::Square)))
                && !is_reserved_grid_ident(ident, flags)
              {
                self.push_local_ident(LocalIdentKind::Grid, ident, Range::new(start, end));
              }
              return Some(());
            }
            (_, prop) => {
              if self.balanced.is_empty()
                && let Some((kind, is_decl)) = prop.dashed_ident()
                && let Some(name) = dashed_ident_name(ident)
              {
                self.push_ident(kind, name, Range::new(start, end), is_decl);
              }
              return Some(());
            }
          }
        }

        if is_declaration_name && self.declaration.kind == PropertyKind::Composes {
          if self.block_nesting_level != 1 {
            self.handle_warning.handle_warning(Warning {
              range: Range::new(start, end),
              kind: WarningKind::UnexpectedComposition {
                message: "not allowed in nested rule",
              },
            });
            return Some(());
          }
          let Some(local_classes) = mode_data
            .composes_local_classes
            .get_valid_local_classes(stream.lexer())
          else {
            self.handle_warning.handle_warning(Warning {
              range: Range::new(start, end),
              kind: WarningKind::UnexpectedComposition {
                message: "only allowed when selector is single :local class",
              },
            });
            return Some(());
          };
          return self.lex_composes(stream, local_classes, start);
        }
      }
      Scope::InAtImport(ref mut import_data) => {
        if !self.balanced.is_empty() || import_data.in_supports() {
          return Some(());
        }

        let ident = stream.slice_trusted(start, end);
        if ident.eq_ignore_ascii_case("layer") {
          import_data.prelude.push(ImportPreludeNode::Layer {
            range: Range::new(start, end),
          });
          import_data.layer = ImportDataLayer::EndLayer {
            value: "",
            range: Range::new(start, end),
          }
        } else if import_data.url.is_none() && import_data.prelude.is_empty() {
          import_data
            .prelude
            .push(ImportPreludeNode::IcssUrlCandidate {
              name: ident,
              range: Range::new(start, end),
            });
        } else if import_data.url.is_none() {
          import_data.prelude.push(ImportPreludeNode::Other {
            range: Range::new(start, end),
          });
        }
      }
      Scope::TopLevel => {
        let Some(mode_data) = &mut self.mode_data else {
          return Some(());
        };

        mode_data.composes_local_classes.invalidate();
      }
      _ => {}
    }
    Some(())
  }

  pub(super) fn handle_comma(&mut self, lexer: &mut Lexer<'s>, start: Pos, end: Pos) -> Option<()> {
    if let Some(last) = self.balanced.last_mut() {
      last.on_comma();
    }

    if self.balanced.is_empty()
      && matches!(self.scope, Scope::InBlock)
      && let DeclarationPhase::TimelineTrigger { seen_name } = &mut self.declaration.phase
    {
      *seen_name = false;
    }

    let Some(mode_data) = &mut self.mode_data else {
      return Some(());
    };

    // Commas inside selector functions do not end the outer selector.
    if self.balanced.last_component().is_none() && self.selector_square_depth == 0 {
      if let Some(pure_global_start) = mode_data
        .pure_selector
        .global_start()
        .filter(|_| mode_data.should_check_selector_purity())
      {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(pure_global_start, start),
          kind: WarningKind::NotPure {
            message: "Selector is not pure (pure selectors must contain at least one local class or id)",
          },
        });
      }
      mode_data.pure_selector = PureSelectorState::Global(end);
    }

    if self.block_nesting_level == 0 {
      mode_data.composes_local_classes.find_comma(lexer)?;
    }

    if let Some(resulting_global_start) = mode_data
      .resulting_global
      .filter(|_| mode_data.is_current_local_mode())
    {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(resulting_global_start, start),
        kind: WarningKind::InconsistentModeResult,
      });
    }

    if self.balanced.len() == 1 {
      let last = self
        .balanced
        .last()
        .expect("a balanced item must exist when the stack length is one");
      let is_local_class = matches!(last.kind, BalancedItemKind::LocalClass);
      let is_global_class = matches!(last.kind, BalancedItemKind::GlobalClass);
      if is_local_class || is_global_class {
        self.balanced.pop_mode_pseudo_class(mode_data);
        if mode_data.resulting_global.is_none() && is_global_class {
          mode_data.resulting_global = Some(start);
        }
      }
    }

    if matches!(self.scope, Scope::InBlock)
      && mode_data.is_property_local_mode()
      && self.declaration.has_animation()
    {
      self.handle_local_keyframes_dependency(lexer)?;
    }

    Some(())
  }
}
