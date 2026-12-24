use super::{
  LexDependencies,
  at_rules::{ImportDataLayer, ImportDataSupports},
  state::{
    AtRuleKind, BalancedItem, BalancedItemKind, PureSelectorState, ScanContext, Scope,
    SelectorIdentKind, SingleLocalClass,
  },
  trivia_only,
};
use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{MAX_CSS_KEYWORD_LEN, decode_css_keyword},
  dependency_types::{Dependency, Range, Warning, WarningKind},
  lexer::{FunctionKind, TokenKind, TokenStream},
};

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub(super) fn handle_left_parenthesis(
    &mut self,
    _: &mut Lexer<'s>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    self
      .balanced
      .push(BalancedItem::new_other(start, end), self.mode_data.as_mut());
    Some(())
  }

  pub(super) fn handle_right_parenthesis(
    &mut self,
    lexer: &mut Lexer<'s>,
    leading_start: Pos,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    if self.balanced.last().is_some_and(|last| {
      matches!(
        last.kind,
        BalancedItemKind::Curly | BalancedItemKind::Square
      )
    }) {
      return Some(());
    }
    let Some(last) = self.balanced.pop(self.mode_data.as_mut()) else {
      return Some(());
    };
    if let Some(mode_data) = &mut self.mode_data {
      let mut is_function = last.kind.is_mode_function();
      let mut function_end = last.range.end;
      if last.kind.is_mode_class() {
        self.balanced.pop_mode_pseudo_class(mode_data);
        let popped = self
          .balanced
          .pop_without_moda_data()
          .expect("a mode pseudo-class must have a preceding balanced item");
        debug_assert!(!matches!(
          popped.kind,
          BalancedItemKind::GlobalClass | BalancedItemKind::LocalClass
        ));
        is_function = popped.kind.is_mode_function();
        function_end = popped.range.end;
      }
      if is_function {
        let is_empty = start == function_end || trivia_only(lexer.slice(function_end, start)?);
        let replacement_start = if is_empty {
          function_end
        } else {
          leading_start
        };
        if is_empty {
          let maybe_left_parenthesis_start = function_end.saturating_sub(1);
          self.warn_unexpected(
            Range::new(maybe_left_parenthesis_start, end),
            "':global()' or ':local()' can't be empty",
          );
        }
        self.push_empty_replace(Range::new(replacement_start, end));
      }
    }
    if let Scope::InAtImport(ref mut import_data) = self.scope {
      let not_in_supports = !import_data.in_supports();
      if matches!(last.kind, BalancedItemKind::Function(FunctionKind::Url)) && not_in_supports {
        import_data.url_range = Some(Range::new(last.range.start, end));
      } else if matches!(last.kind, BalancedItemKind::Function(FunctionKind::Layer))
        && not_in_supports
      {
        import_data.layer = ImportDataLayer::EndLayer {
          value: lexer.slice(last.range.end, end - 1)?,
          range: Range::new(last.range.start, end),
        };
      } else if matches!(
        last.kind,
        BalancedItemKind::Function(FunctionKind::Supports)
      ) {
        import_data.supports = ImportDataSupports::EndSupports {
          value: lexer.slice(last.range.end, end - 1)?,
          range: Range::new(last.range.start, end),
        }
      }
    }
    Some(())
  }

  #[inline]
  pub(super) fn in_view_transition_selector(&self) -> bool {
    self.scan_context.scans_selectors()
      && !self.balanced.is_empty()
      && self
        .balanced
        .0
        .iter()
        .rev()
        .find(|item| !item.kind.is_mode_function() && !item.kind.is_mode_class())
        .is_some_and(|last| matches!(last.kind, BalancedItemKind::ViewTransition))
  }

  pub(super) fn handle_class_or_id(
    &mut self,
    lexer: &mut Lexer<'s>,
    kind: SelectorIdentKind,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let Some(mode_data) = self.mode_data.as_ref() else {
      return Some(());
    };
    let (empty_token, invalid_message) = match kind {
      SelectorIdentKind::Class => (".", "Invalid class selector syntax"),
      SelectorIdentKind::Id => ("#", "Invalid id selector syntax"),
    };
    let name = lexer.slice_trusted(start, end);
    if name == empty_token {
      self.warn_unexpected(Range::new(start, end), invalid_message);
      return Some(());
    }
    let range = Range::new(start, end);
    if mode_data.is_current_local_mode() {
      let explicit = mode_data.is_mode_explicit();
      let dep = match kind {
        SelectorIdentKind::Class => Dependency::LocalClass {
          name,
          range,
          explicit,
        },
        SelectorIdentKind::Id => Dependency::LocalId {
          name,
          range,
          explicit,
        },
      };
      self.dependency_context.push_dependency(dep);
      let mode_data = self
        .mode_data
        .as_mut()
        .expect("CSS Modules mode data must exist while handling class or id selector");
      if self.block_nesting_level == 0 {
        match kind {
          SelectorIdentKind::Class => {
            mode_data
              .composes_local_classes
              .find_local_class(start + 1, end);
          }
          SelectorIdentKind::Id => {
            mode_data.composes_local_classes.invalidate();
          }
        }
      }
      if mode_data.is_pure_mode() {
        mode_data.pure_selector = PureSelectorState::Pure;
      }
    } else if kind == SelectorIdentKind::Class && self.selector_square_depth == 0 {
      let ident = &name[1..];
      if !ident.starts_with("--") && self.contains_icss_symbol(ident) {
        self
          .dependency_context
          .push_dependency(Dependency::ICSSSelectorSymbol {
            name: ident,
            range: Range::new(start + 1, end),
          });
      }
    }
    Some(())
  }

  pub(super) fn handle_left_curly_bracket(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    if matches!(self.scope, Scope::InBlock)
      && (self.selector_square_depth != 0
        || self.balanced.last_component().is_some()
        || matches!(
          self.scan_context,
          ScanContext::GenericValue | ScanContext::SpecialValue(_)
        ))
    {
      self.balanced.push(
        BalancedItem::new_curly(start, start + 1),
        self.mode_data.as_mut(),
      );
      return Some(());
    }
    match self.scope {
      Scope::TopLevel => {
        self.allow_import_at_rule = false;
        self.structural_block_depth += 1;
        self.scope = Scope::InBlock;
        if self.mode_data.is_none()
          || matches!(&self.mode_data, Some(mode_data) if !matches!(mode_data.composes_local_classes.is_single, SingleLocalClass::AtKeyword))
        {
          self.block_nesting_level = 1;
        }
      }
      Scope::InBlock => {
        self.structural_block_depth += 1;
        let is_at_rule_block = matches!(
            &self.mode_data,
            Some(mode_data)
                if matches!(mode_data.composes_local_classes.is_single, SingleLocalClass::AtKeyword)
        );
        if !is_at_rule_block {
          self.block_nesting_level += 1;
        }
      }
      Scope::AtImportInvalid { in_block } => {
        let mut depth = 1u32;
        while depth > 0 {
          match stream.next(false).token.kind {
            TokenKind::LeftCurlyBracket => depth += 1,
            TokenKind::RightCurlyBracket => depth -= 1,
            TokenKind::Eof => return None,
            _ => {}
          }
        }
        while self.balanced.pop(self.mode_data.as_mut()).is_some() {}
        if in_block {
          self.scope = Scope::InBlock;
          self.set_scan_context(stream, ScanContext::BlockItem);
        } else {
          self.scope = Scope::TopLevel;
          self.set_scan_context(stream, ScanContext::TopLevel);
          self.is_next_rule_prelude = true;
        }
        return Some(());
      }
      _ => return Some(()),
    }
    if self.mode_data.is_none() {
      self.set_scan_context(stream, ScanContext::BlockItem);
      return Some(());
    }
    if let Some(mode_data) = &mut self.mode_data {
      if let Some(pure_global_start) = mode_data
        .pure_selector
        .global_start()
        .filter(|_| mode_data.should_check_selector_purity())
      {
        self.handle_warning.handle_warning(Warning {
                    range: Range::new(pure_global_start, start),
                    kind: WarningKind::NotPure {
                        message: "Selector is not pure (pure selectors must contain at least one local class or id)",
                    }
                });
      }

      // Only a style rule can pass local selector purity to its children.
      if mode_data.is_pure_mode()
        && (mode_data.pure_block_depth > 0
          || self.scan_context == ScanContext::AtRule(AtRuleKind::Keyframes)
          || (self.scan_context == ScanContext::Selector
            && mode_data.pure_selector.passes_block_purity()))
      {
        mode_data.pure_block_depth += 1;
      }

      // A grouping at-rule starts its child selectors with a fresh purity check.
      mode_data.pure_selector = PureSelectorState::Global(end);

      mode_data.enter_block(self.block_nesting_level);

      if let Some(resulting_global_start) = mode_data
        .resulting_global
        .filter(|_| mode_data.is_current_local_mode())
      {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(resulting_global_start, start),
          kind: WarningKind::InconsistentModeResult,
        });
      }
      mode_data.resulting_global = None;

      self.balanced.update_property_mode(mode_data);
      self.balanced.pop_mode_pseudo_class(mode_data);
      if self.is_next_rule_prelude && self.block_nesting_level == 0 {
        let mode_data = self
          .mode_data
          .as_mut()
          .expect("CSS Modules mode data must exist while finishing a selector");
        mode_data.composes_local_classes.reset_to_initial();
      }

      debug_assert!(
        self.balanced.is_empty(),
        "balanced should be empty when end of selector"
      );
    }
    self.declaration.reset();
    self.set_scan_context(stream, ScanContext::BlockItem);
    Some(())
  }

  pub(super) fn handle_right_curly_bracket(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    _: Pos,
    end: Pos,
  ) -> Option<()> {
    if let Some(mode_data) = &mut self.mode_data
      && mode_data.pure_block_depth > 0
    {
      mode_data.pure_block_depth -= 1;
      mode_data.pure_selector = PureSelectorState::Global(end);
    }
    self.structural_block_depth = self.structural_block_depth.saturating_sub(1);
    if matches!(self.scope, Scope::AtImportInvalid { in_block: false }) {
      self.scope = Scope::TopLevel;
      self.set_scan_context(stream, ScanContext::TopLevel);
      self.is_next_rule_prelude = true;
    } else if matches!(
      self.scope,
      Scope::InBlock | Scope::AtImportInvalid { in_block: true }
    ) {
      self.scope = Scope::InBlock;
      self.finish_property_value(stream.lexer_mut(), end)?;
      if self.block_nesting_level > 0 {
        self.block_nesting_level -= 1;
      }
      if let Some(mode_data) = &mut self.mode_data {
        mode_data.clear_pure_ignore_pending();
        mode_data.exit_block(self.block_nesting_level);
      }
      if self.block_nesting_level == 0 {
        self.scope = Scope::TopLevel;
        self.set_scan_context(stream, ScanContext::TopLevel);
        self.is_next_rule_prelude = true;
        if let Some(mode_data) = &mut self.mode_data {
          mode_data.composes_local_classes.reset_to_initial();
        }
      } else {
        self.set_scan_context(stream, ScanContext::BlockItem);
      }
    }
    Some(())
  }

  pub(super) fn handle_pseudo_function(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let function = stream.function_kind();
    let name = stream.slice_trusted(start, end);
    if let Some(mode_data) = &mut self.mode_data {
      if name.eq_ignore_ascii_case(":import(") {
        self.lex_icss_import(stream);
        self.push_empty_replace(Range::new(start, stream.consumed_pos()));
        return Some(());
      }
      if name.eq_ignore_ascii_case(":global(") || name.eq_ignore_ascii_case(":local(") {
        let is_inside_mode_function = mode_data.is_inside_mode_function();
        if is_inside_mode_function {
          self.warn_nested_mode_pseudo(stream, start, end)?;
        }

        let next = stream.peek_parser_token();
        if next.token.kind == TokenKind::Eof {
          return None;
        }
        self.push_empty_replace(Range::new(start, next.token.range.start));
      } else if self.block_nesting_level == 0 {
        mode_data.composes_local_classes.invalidate();
      }
    }
    let mut item = BalancedItem::new_pseudo_function(function, start, end);
    if function == FunctionKind::Other && start > 0 && stream.byte_at(start - 1) == Some(b':') {
      let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
      if matches!(
        decode_css_keyword(stream.slice_trusted(start + 1, end - 1), &mut normalized),
        Some(
          "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new"
        )
      ) {
        item.kind = BalancedItemKind::ViewTransition;
      }
    }
    self.balanced.push(item, self.mode_data.as_mut());
    Some(())
  }

  pub(super) fn handle_pseudo_class(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let Some(mode_data) = &self.mode_data else {
      return Some(());
    };
    let name = stream.slice_trusted(start, end);
    if name.eq_ignore_ascii_case(":global") || name.eq_ignore_ascii_case(":local") {
      if mode_data.is_inside_mode_function() {
        self.warn_nested_mode_pseudo(stream, start, end)?;
      }

      let next = stream.peek_parser_token();
      if next.token.kind == TokenKind::Eof {
        return None;
      }
      if !next.leading.has_whitespace() {
        let missing_whitespace = match stream.byte_at(next.token.range.start) {
          Some(b'.' | b'#') => true,
          Some(b'{') => next.leading.first_comment_start.is_some(),
          _ => false,
        };
        if missing_whitespace {
          self.warn_unexpected(Range::new(start, end), "Missing trailing whitespace");
        }
      }
      self.balanced.push(
        BalancedItem::new_mode_class(name.eq_ignore_ascii_case(":local"), start, end),
        self.mode_data.as_mut(),
      );
      self.push_empty_replace(Range::new(
        start,
        next.leading.first_comment_start.unwrap_or(next.leading.end),
      ));
      return Some(());
    }
    if matches!(self.scope, Scope::TopLevel) && name.eq_ignore_ascii_case(":export") {
      self.lex_icss_export(stream)?;
      self.push_empty_replace(Range::new(start, stream.consumed_pos()));
      return Some(());
    }

    if self.block_nesting_level == 0
      && let Some(mode_data) = &mut self.mode_data
    {
      mode_data.composes_local_classes.invalidate();
    }
    Some(())
  }
}
