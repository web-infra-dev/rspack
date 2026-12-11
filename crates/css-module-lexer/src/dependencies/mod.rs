//! Streaming CSS dependency state machine.

mod at_rules;
mod composes;
mod icss;
mod properties;
mod selectors;
mod state;
mod values;

use smallvec::SmallVec;

pub(crate) use self::properties::{PropertyKind, special_value_is_candidate};
pub use self::state::ModeData;
use self::{
  properties::normalize_keyword,
  state::{
    BalancedItem, BalancedItemKind, BalancedStack, BlockItemCheckpoint, DeclarationPhase,
    DeclarationState, IcssSymbolTable, ModeCheckpoint, ScanContext, Scope, SelectorIdentKind,
    WarningHandler,
  },
};
use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, dashed_ident_name_start, is_css_modules_magic_comment,
    is_css_modules_pure_magic_comment, is_css_space_byte,
  },
  dependency_types::{
    Dependency, DependencyContext, LocalIdentKind, Mode, Range, Warning, WarningKind,
  },
  lexer::{Token, TokenKind, TokenStream},
  parser::{BlockItemKind, BlockItemProgress, RecoveryBoundary, resolve_block_item},
};

#[derive(Debug)]
pub struct LexDependencies<'s, W> {
  dependency_context: DependencyContext<'s>,
  mode_data: Option<ModeData<'s>>,
  scope: Scope<'s>,
  block_nesting_level: u32,
  allow_import_at_rule: bool,
  balanced: BalancedStack,
  is_next_rule_prelude: bool,
  scan_context: ScanContext,
  selector_square_depth: u32,
  declaration: DeclarationState,
  icss_symbols: IcssSymbolTable<'s>,
  handle_warning: WarningHandler<'s, W>,
  block_item_checkpoint: Option<BlockItemCheckpoint<'s>>,
}

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub fn new(handle_warning: W, mode: Mode) -> Self {
    Self::with_context(DependencyContext::new(), handle_warning, mode)
  }

  pub(crate) fn with_context(
    dependency_context: DependencyContext<'s>,
    handle_warning: W,
    mode: Mode,
  ) -> Self {
    Self {
      dependency_context,
      mode_data: if mode == Mode::Css {
        None
      } else {
        Some(ModeData::new(mode))
      },
      scope: Scope::TopLevel,
      block_nesting_level: 0,
      allow_import_at_rule: true,
      balanced: Default::default(),
      is_next_rule_prelude: true,
      scan_context: ScanContext::TopLevel,
      selector_square_depth: 0,
      declaration: DeclarationState::default(),
      icss_symbols: IcssSymbolTable::default(),
      handle_warning: WarningHandler {
        inner: handle_warning,
        deferred: false,
        pending: SmallVec::new(),
      },
      block_item_checkpoint: None,
    }
  }

  pub fn dependency_context(&self) -> &DependencyContext<'s> {
    &self.dependency_context
  }

  pub fn into_dependency_context(self) -> DependencyContext<'s> {
    self.dependency_context
  }

  #[inline]
  fn set_scan_context(&mut self, stream: &mut TokenStream<'_, 's>, scan_context: ScanContext) {
    if self.scan_context == scan_context {
      return;
    }
    match self.scan_context {
      ScanContext::Selector | ScanContext::ScopePrelude => self.selector_square_depth = 0,
      ScanContext::AtRule(_) => stream.reset_at_rule_scan_state(),
      ScanContext::GenericValue | ScanContext::SpecialValue(_) => stream.reset_value_scan_states(),
      _ => {}
    }
    self.scan_context = scan_context;
  }

  /// Drive dependency extraction from the forward token stream.
  pub fn lex_streaming(&mut self, source: &mut Lexer<'s>) {
    let selector_fast_forward_enabled = source.source_end() >= 256;
    let mode = self
      .mode_data
      .as_ref()
      .map_or(Mode::Css, ModeData::default_mode);
    self
      .dependency_context
      .reserve_estimated_capacity(source.source_end() as usize, mode);
    let mut stream = TokenStream::from_lexer(source);
    let keep_comments = self.mode_data.as_ref().is_some_and(ModeData::is_pure_mode);
    let has_mode = self.mode_data.is_some();
    self.lex_streaming_inner(
      &mut stream,
      keep_comments,
      has_mode,
      selector_fast_forward_enabled,
    );
  }

  #[inline(always)]
  fn lex_streaming_inner(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    keep_comments: bool,
    has_mode: bool,
    selector_fast_forward_enabled: bool,
  ) {
    loop {
      if self.scan_context == ScanContext::BlockItem && stream.block_item.is_none() {
        let first = stream.peek(keep_comments).token;
        if first.kind == TokenKind::Ident {
          let name = stream.slice_trusted(first.range.start, first.range.end);
          let custom = dashed_ident_name_start(name).is_some();
          let property = if !has_mode {
            PropertyKind::Generic
          } else {
            let property_local = self
              .mode_data
              .as_ref()
              .is_some_and(ModeData::is_property_local_mode);
            if custom {
              if property_local {
                PropertyKind::CustomProperty
              } else {
                PropertyKind::Generic
              }
            } else {
              Self::classify_property(name, first.flags, property_local)
            }
          };
          let (prepared, flat_probe_start) = stream.prepare_declaration(
            first,
            custom,
            property == PropertyKind::Generic && self.icss_symbols.is_empty() && !keep_comments,
          );
          if !prepared {
            self.block_item_checkpoint = Some(BlockItemCheckpoint {
              dependencies: self.dependency_context.checkpoint(),
              balanced: self.balanced.len(),
              mode: self.mode_data.as_ref().map(|mode| ModeCheckpoint {
                current: mode.current,
                resulting_global: mode.resulting_global,
                pure_ignore_pending: mode.pure_ignore_pending,
                pure_selector: mode.pure_selector,
                composes: (property == PropertyKind::Composes)
                  .then(|| mode.composes_local_classes.clone()),
              }),
            });
            self.handle_warning.deferred = true;
            stream.begin_block_item(custom, has_mode, flat_probe_start);
          }
          self.declaration.kind = property;
          self.declaration.phase = if property == PropertyKind::CustomProperty {
            DeclarationPhase::PendingCustomProperty(first.range)
          } else {
            DeclarationPhase::None
          };
          self.is_next_rule_prelude = false;
          self.set_scan_context(stream, ScanContext::DeclarationName);
        } else if !matches!(
          first.kind,
          TokenKind::Comment
            | TokenKind::BadComment
            | TokenKind::AtKeyword
            | TokenKind::Semicolon
            | TokenKind::RightCurlyBracket
            | TokenKind::Eof
        ) {
          self.is_next_rule_prelude = true;
          if self.block_nesting_level == 0
            && let Some(mode_data) = &mut self.mode_data
          {
            mode_data.composes_local_classes.reset_to_initial();
          }
          self.set_scan_context(stream, ScanContext::Selector);
        }
      }
      let (item, progress) = stream.next_with_progress(keep_comments);
      let token = item.token;
      if self.apply_block_item_progress(stream, keep_comments, progress) {
        continue;
      }
      let is_trivia = matches!(token.kind, TokenKind::Comment | TokenKind::BadComment);
      // The `!important` suffix isn't a local identifier candidate.
      let is_important = if token.kind.is_trivia() {
        false
      } else {
        std::mem::take(&mut self.declaration.important_pending)
          && token.kind == TokenKind::Ident
          && {
            let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
            normalize_keyword(
              stream.slice_trusted(token.range.start, token.range.end),
              token.flags,
              &mut normalized,
            ) == Some("important")
          }
      };

      if self.scan_context == ScanContext::TopLevel
        && self.is_next_rule_prelude
        && token.kind != TokenKind::AtKeyword
      {
        self.set_scan_context(stream, ScanContext::Selector);
      }

      let scans_selectors = self.scan_context.scans_selectors();
      let consumes_subgrammar = token.kind == TokenKind::Function
        || (token.kind == TokenKind::Ident && self.declaration.kind == PropertyKind::Composes);
      let mut result = Some(());
      match token.kind {
        TokenKind::Comment | TokenKind::BadComment => {
          result = self.handle_comment(stream.lexer_mut(), token.range.start, token.range.end);
        }
        TokenKind::WhiteSpace => {}
        TokenKind::QuotedString | TokenKind::BadString => {
          result = self.handle_string(
            stream.lexer_mut(),
            token.range.start,
            token.range.end,
            token.flags,
          );
        }
        TokenKind::Url => {
          result = self.handle_url(
            stream.lexer_mut(),
            token.range.start,
            token.range.end,
            token.value_range.start,
            token.value_range.end,
            token.flags,
          );
        }
        TokenKind::Function => {
          result = self.handle_function(stream, token.range.start, token.range.end);
        }
        TokenKind::Ident
          if self.scan_context == ScanContext::DeclarationName
            && self.declaration.kind != PropertyKind::Composes => {}
        TokenKind::Ident => {
          result = self.handle_ident(
            stream,
            token.range.start,
            token.range.end,
            token.flags,
            is_important,
          );
        }
        TokenKind::AtKeyword
          if matches!(
            self.scan_context,
            ScanContext::GenericValue | ScanContext::SpecialValue(_)
          ) => {}
        TokenKind::AtKeyword => {
          result = self.handle_at_keyword(stream, token.range.start, token.range.end, token.flags);
        }
        TokenKind::IdHash | TokenKind::Hash if !has_mode || !scans_selectors => {}
        TokenKind::IdHash | TokenKind::Hash => {
          let id_end = if token.kind == TokenKind::Hash {
            token.range.start + 1
          } else {
            token.range.end
          };
          result = self.handle_class_or_id(
            stream.lexer_mut(),
            SelectorIdentKind::Id,
            token.range.start,
            id_end,
          );
        }
        TokenKind::Delim
          if matches!(self.scan_context, ScanContext::SpecialValue(_))
            && self.balanced.is_empty()
            && stream.byte_at(token.range.start) == Some(b'!') =>
        {
          self.declaration.important_pending = true;
        }
        TokenKind::Delim
          if (!has_mode || !scans_selectors)
            && matches!(stream.byte_at(token.range.start), Some(b'#' | b'.')) => {}
        TokenKind::Delim
          if self.in_view_transition_selector()
            && stream.byte_at(token.range.start) == Some(b'.') => {}
        TokenKind::Delim if stream.byte_at(token.range.start) == Some(b'#') => {
          result = self.handle_class_or_id(
            stream.lexer_mut(),
            SelectorIdentKind::Id,
            token.range.start,
            token.range.end,
          );
        }
        TokenKind::Delim if stream.byte_at(token.range.start) == Some(b'.') => {
          let mut class_start = token.range.start;
          let mut class_end = token.range.end;
          let mut consumes_name = false;
          let mut consumes_parser_token = false;
          if stream.lexer().could_start_ident_at(token.range.end) {
            let next = stream.peek(keep_comments);
            if next.token.kind == TokenKind::Ident && next.token.range.start == token.range.end {
              class_end = next.token.range.end;
              consumes_name = true;
            }
          } else if stream.byte_at(token.range.end) == Some(b'/')
            && stream.byte_at(token.range.end + 1) == Some(b'*')
          {
            let next = stream.peek_parser_token();
            if next.token.kind == TokenKind::Ident && !next.leading.has_whitespace() {
              class_start = next.token.range.start;
              class_end = next.token.range.end;
              consumes_parser_token = true;
            }
          }
          result = self.handle_class_or_id(
            stream.lexer_mut(),
            SelectorIdentKind::Class,
            class_start,
            class_end,
          );
          if consumes_parser_token {
            stream.next_parser_token();
          } else if consumes_name {
            stream.next(keep_comments);
          }
        }
        TokenKind::Delim if scans_selectors => {
          if self.block_nesting_level == 0
            && let Some(mode_data) = &mut self.mode_data
          {
            mode_data.composes_local_classes.invalidate();
          }
        }
        TokenKind::Colon if self.scan_context == ScanContext::DeclarationName => {
          result = self.enter_property_value(stream);
        }
        TokenKind::Colon if !has_mode || !scans_selectors => {}
        TokenKind::Colon => {
          if stream.lexer().could_start_ident_at(token.range.end) {
            let next = stream.peek(keep_comments);
            if matches!(next.token.kind, TokenKind::Ident | TokenKind::Function)
              && next.token.range.start == token.range.end
            {
              let (ident_start, end, function) = (
                next.token.range.start,
                next.token.range.end,
                next.token.kind == TokenKind::Function,
              );
              stream.next(keep_comments);
              result = if function {
                self.handle_pseudo_function(stream, token.range.start, ident_start, end)
              } else {
                self.handle_pseudo_class(stream, token.range.start, ident_start, end)
              };
            }
          } else if stream.byte_at(token.range.end) == Some(b'/')
            && stream.byte_at(token.range.end + 1) == Some(b'*')
          {
            let next = stream.peek_parser_token();
            if matches!(next.token.kind, TokenKind::Ident | TokenKind::Function)
              && !next.leading.has_whitespace()
            {
              let (ident_start, end, function) = (
                next.token.range.start,
                next.token.range.end,
                next.token.kind == TokenKind::Function,
              );
              stream.next_parser_token();
              result = if function {
                self.handle_pseudo_function(stream, token.range.start, ident_start, end)
              } else {
                self.handle_pseudo_class(stream, token.range.start, ident_start, end)
              };
            }
          }
        }
        TokenKind::LeftSquareBracket if scans_selectors => {
          self.selector_square_depth += 1;
          if self.block_nesting_level == 0
            && let Some(mode_data) = &mut self.mode_data
          {
            mode_data.composes_local_classes.invalidate();
          }
        }
        TokenKind::RightSquareBracket if scans_selectors => {
          self.selector_square_depth = self.selector_square_depth.saturating_sub(1);
        }
        TokenKind::LeftSquareBracket => {
          self.balanced.push(
            BalancedItem::new_square(token.range.start, token.range.end),
            self.mode_data.as_mut(),
          );
        }
        TokenKind::RightSquareBracket
          if self
            .balanced
            .last()
            .is_some_and(|last| matches!(last.kind, BalancedItemKind::Square)) =>
        {
          self.balanced.pop(self.mode_data.as_mut());
        }
        TokenKind::LeftParenthesis => {
          result =
            self.handle_left_parenthesis(stream.lexer_mut(), token.range.start, token.range.end);
        }
        TokenKind::RightParenthesis => {
          result = self.handle_right_parenthesis(
            stream.lexer_mut(),
            item.leading.range.start,
            token.range.start,
            token.range.end,
          );
        }
        TokenKind::Comma => {
          result = self.handle_comma(stream.lexer_mut(), token.range.start, token.range.end);
        }
        TokenKind::Semicolon | TokenKind::RightCurlyBracket | TokenKind::Eof => {
          result = self.handle_recovery_boundary(stream, token);
        }
        TokenKind::LeftCurlyBracket => {
          result = self.handle_left_curly_bracket(stream, token.range.start, token.range.end);
        }
        _ => {}
      }

      // Subgrammars publish any transitions from the extra tokens they consume.
      if consumes_subgrammar
        && self.apply_block_item_progress(stream, keep_comments, stream.block_item_progress())
      {
        continue;
      }
      if result.is_none() {
        return;
      }
      match self.scan_context {
        ScanContext::Selector | ScanContext::ScopePrelude if selector_fast_forward_enabled => {
          self.fast_forward_selector(stream, keep_comments, has_mode);
        }
        ScanContext::AtRule(_)
          if !matches!(self.scope, Scope::InAtImport(_) | Scope::AtImportInvalid) =>
        {
          self.fast_forward_at_rule(stream, keep_comments);
        }
        ScanContext::SpecialValue(property) => {
          self.fast_forward_special_value(stream, property, keep_comments);
        }
        ScanContext::GenericValue if !is_trivia => {
          self.fast_forward_generic_value(stream, keep_comments);
        }
        _ => {}
      }
    }
  }

  #[inline(always)]
  fn apply_block_item_progress(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    keep_comments: bool,
    mut progress: BlockItemProgress,
  ) -> bool {
    if progress == BlockItemProgress::ResolveRule {
      resolve_block_item(stream, keep_comments);
      progress = stream.block_item_progress();
    }
    matches!(progress, BlockItemProgress::Finished(_))
      && self.finish_block_item(stream) != BlockItemKind::Declaration
  }

  fn finish_block_item(&mut self, stream: &mut TokenStream<'_, 's>) -> BlockItemKind {
    let selected = stream.finish_block_item();
    let checkpoint = self
      .block_item_checkpoint
      .take()
      .expect("candidate effects have a checkpoint");
    self
      .handle_warning
      .finish(selected == BlockItemKind::Declaration);
    if selected != BlockItemKind::Declaration {
      self.dependency_context.rollback(checkpoint.dependencies);
      // Unwind speculative items through the stack so mode nesting counters
      // are restored before selector events are replayed.
      while self.balanced.len() > checkpoint.balanced {
        self.balanced.pop(self.mode_data.as_mut());
      }
      if let Some(checkpoint) = checkpoint.mode {
        let mode = self
          .mode_data
          .as_mut()
          .expect("a mode checkpoint has mode data");
        mode.current = checkpoint.current;
        mode.resulting_global = checkpoint.resulting_global;
        mode.pure_ignore_pending = checkpoint.pure_ignore_pending;
        mode.pure_selector = checkpoint.pure_selector;
        if let Some(composes) = checkpoint.composes {
          mode.composes_local_classes = composes;
        }
      }
      self.declaration.reset();
      if selected == BlockItemKind::Rule
        && self.block_nesting_level == 0
        && let Some(mode) = &mut self.mode_data
      {
        mode.composes_local_classes.reset_to_initial();
      }
      self.is_next_rule_prelude = selected == BlockItemKind::Rule;
      self.set_scan_context(
        stream,
        if self.is_next_rule_prelude {
          ScanContext::Selector
        } else {
          ScanContext::BlockItem
        },
      );
    }
    selected
  }

  // Keep one closure type across scanner entry points so the generic scanner
  // only needs one ICSS-symbol specialization.
  fn icss_symbol_predicate(&self) -> impl FnMut(&str) -> bool + '_ {
    |ident| self.contains_icss_symbol(ident)
  }

  #[inline]
  fn fast_forward_selector(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    keep_comments: bool,
    has_mode: bool,
  ) {
    // Every identifier in a view-transition pseudo-element is a local name,
    // including names that are not otherwise selector candidates.
    if self.in_view_transition_selector() {
      return;
    }
    let mut square_depth = self.selector_square_depth;
    let invalidates_composes = stream.fast_forward_selector_if_buffer_empty(
      &mut square_depth,
      keep_comments,
      has_mode,
      self.icss_symbol_predicate(),
      is_css_modules_pure_magic_comment,
    );
    self.selector_square_depth = square_depth;
    if invalidates_composes
      && self.block_nesting_level == 0
      && let Some(mode_data) = &mut self.mode_data
    {
      mode_data.composes_local_classes.invalidate();
    }
  }

  #[inline]
  fn is_active_local_mode(&self) -> bool {
    let Some(mode_data) = &self.mode_data else {
      return false;
    };
    if matches!(
      self.scan_context,
      ScanContext::GenericValue | ScanContext::SpecialValue(_)
    ) {
      mode_data.is_property_local_mode()
    } else {
      mode_data.is_current_local_mode()
    }
  }

  #[inline]
  fn fast_forward_generic_value(&self, stream: &mut TokenStream<'_, 's>, keep_comments: bool) {
    let track_local_functions = self.is_active_local_mode();
    let preserve_strings = self
      .balanced
      .last()
      .is_some_and(|last| last.kind.is_url_like());
    let preserve_delimiters = !self.balanced.is_empty();
    if self.icss_symbols.is_empty() && !keep_comments {
      stream.fast_forward_generic_value_without_candidates_if_buffer_empty(
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
      );
    } else {
      stream.fast_forward_generic_value_if_buffer_empty(
        keep_comments,
        preserve_strings,
        preserve_delimiters,
        track_local_functions,
        self.icss_symbol_predicate(),
        is_css_modules_pure_magic_comment,
      );
    }
  }

  #[inline]
  fn fast_forward_at_rule(&self, stream: &mut TokenStream<'_, 's>, keep_comments: bool) {
    let track_local_functions = self.is_active_local_mode();
    let preserve_strings = self
      .balanced
      .last()
      .is_some_and(|last| last.kind.is_url_like());
    let preserve_delimiters = !self.balanced.is_empty();
    stream.fast_forward_at_rule_if_buffer_empty(
      keep_comments,
      preserve_strings,
      preserve_delimiters,
      track_local_functions,
      self.icss_symbol_predicate(),
      is_css_modules_pure_magic_comment,
    );
  }

  #[inline]
  fn fast_forward_special_value(
    &self,
    stream: &mut TokenStream<'_, 's>,
    property: PropertyKind,
    keep_comments: bool,
  ) {
    // An animation name may be any top-level identifier, so the raw
    // scanner usually stops immediately. Continue tokenizing directly.
    // View-transition names and `!important` also skip fast-forwarding.
    if self.declaration.important_pending
      || property == PropertyKind::Animation
      || property.is_view_transition()
    {
      return;
    }
    let track_local_functions = self.is_active_local_mode();
    let preserve_strings = property.is_grid()
      || self
        .balanced
        .last()
        .is_some_and(|last| last.kind.is_url_like());
    let preserve_delimiters = property.is_grid() || !self.balanced.is_empty();
    let icss_symbols = self.icss_symbols.as_set();
    stream.fast_forward_special_value_if_buffer_empty(
      keep_comments,
      preserve_strings,
      preserve_delimiters,
      track_local_functions,
      property,
      icss_symbols,
    );
  }

  #[inline]
  fn contains_icss_symbol(&self, value: &str) -> bool {
    self.icss_symbols.contains(value)
  }

  fn insert_icss_symbol(&mut self, value: &'s str) {
    self.icss_symbols.insert(value);
  }

  #[inline]
  fn push_local_ident(&mut self, kind: LocalIdentKind, name: &'s str, range: Range) {
    self
      .dependency_context
      .push_dependency(Dependency::LocalIdent { kind, name, range });
  }

  #[inline]
  fn push_local_ident_decl(&mut self, kind: LocalIdentKind, name: &'s str, range: Range) {
    self
      .dependency_context
      .push_dependency(Dependency::LocalIdentDecl { kind, name, range });
  }

  #[inline]
  fn push_empty_replace(&mut self, range: Range) {
    self
      .dependency_context
      .push_dependency(Dependency::Replace { content: "", range });
  }

  #[inline]
  fn warn_unexpected(&mut self, range: Range, message: &'static str) {
    self.handle_warning.handle_warning(Warning {
      range,
      kind: WarningKind::Unexpected { message },
    });
  }

  #[inline]
  fn warn_nested_mode_pseudo(
    &mut self,
    stream: &TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    self.handle_warning.handle_warning(Warning {
      range: Range::new(start, end),
      kind: WarningKind::ExpectedNotInside {
        pseudo: stream.slice(start, end)?,
      },
    });
    Some(())
  }

  fn magic_comments_before(lexer: &Lexer<'s>, start: Pos) -> Option<&'s str> {
    let input = lexer.slice(0, start)?;
    let range = preceding_comment_range(input)?;
    lexer.slice(range.start, range.end)
  }

  fn handle_comment(&mut self, lexer: &mut Lexer<'s>, start: Pos, end: Pos) -> Option<()> {
    let Some(mode_data) = &mut self.mode_data else {
      return Some(());
    };
    if !mode_data.is_pure_mode() || end < start + 4 {
      return Some(());
    }

    let content = lexer.slice(start + 2, end - 2)?;
    if is_css_modules_magic_comment(content, "cssmodules-pure-ignore") {
      mode_data.mark_pure_ignore();
    } else if matches!(self.scope, Scope::TopLevel)
      && self.block_nesting_level == 0
      && is_css_modules_magic_comment(content, "cssmodules-pure-no-check")
    {
      mode_data.mark_pure_no_check();
    }
    Some(())
  }

  /// Synchronize statement and block state in one place. Inner component
  /// delimiters cannot end a declaration; @import retains its legacy recovery
  /// at a semicolon even inside malformed url()/supports() functions.
  fn handle_recovery_boundary(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    token: Token,
  ) -> Option<()> {
    let nested = self.selector_square_depth != 0
      || self
        .balanced
        .0
        .iter()
        .any(|item| !item.kind.is_mode_class())
      || stream.value_is_nested();
    let import_semicolon = token.kind == TokenKind::Semicolon
      && matches!(
        self.scope,
        Scope::InAtImport(_) | Scope::AtImportInvalid | Scope::AtNamespaceInvalid
      );
    match RecoveryBoundary::at(token.kind, nested && !import_semicolon) {
      Some(RecoveryBoundary::Eof) => {
        if self.scan_context.scans_selectors()
          && let Some(unclosed) = self.balanced.last_component()
        {
          self.handle_warning.handle_warning(Warning {
            range: unclosed.range,
            kind: WarningKind::InvalidSelector {
              message: "Unclosed function or block in selector",
            },
          });
        }
        None
      }
      Some(RecoveryBoundary::Semicolon) => {
        stream.reset_value_scan_states();
        self.handle_semicolon(stream.lexer_mut(), token.range.start, token.range.end)?;
        if import_semicolon {
          // A recovered import must not leave an unfinished function/mode
          // stack attached to the next top-level rule.
          while self.balanced.pop(self.mode_data.as_mut()).is_some() {}
        }
        match self.scope {
          Scope::TopLevel => {
            self.set_scan_context(stream, ScanContext::TopLevel);
            self.is_next_rule_prelude = true;
          }
          Scope::InBlock => self.set_scan_context(stream, ScanContext::BlockItem),
          _ => {}
        }
        Some(())
      }
      Some(RecoveryBoundary::RightCurly) => {
        stream.reset_value_scan_states();
        self.handle_right_curly_bracket(stream, token.range.start, token.range.end)
      }
      None => {
        if token.kind == TokenKind::RightCurlyBracket
          && self
            .balanced
            .last()
            .is_some_and(|last| matches!(last.kind, BalancedItemKind::Curly))
        {
          self.balanced.pop(self.mode_data.as_mut());
        }
        Some(())
      }
    }
  }
}

fn preceding_comment_range(input: &str) -> Option<Range> {
  let bytes = input.as_bytes();
  let mut cursor = bytes.len();
  let end = cursor as Pos;
  let mut start = None;

  loop {
    while cursor > 0 && is_css_space_byte(bytes[cursor - 1]) {
      cursor -= 1;
    }
    if cursor < 2 || &bytes[cursor - 2..cursor] != b"*/" {
      break;
    }
    let Some(comment_start) = input[..cursor - 2].rfind("/*") else {
      break;
    };
    start = Some(comment_start as Pos);
    cursor = comment_start;
  }

  start.map(|start| Range::new(start, end))
}

fn trivia_only(input: &str) -> bool {
  if input.is_empty() {
    return false;
  }
  let bytes = input.as_bytes();
  let mut position = 0;
  while position < bytes.len() {
    if is_css_space_byte(bytes[position]) {
      position += 1;
      continue;
    }
    if position + 1 < bytes.len() && bytes[position] == b'/' && bytes[position + 1] == b'*' {
      position += 2;
      while position + 1 < bytes.len() && !(bytes[position] == b'*' && bytes[position + 1] == b'/')
      {
        position += 1;
      }
      if position + 1 >= bytes.len() {
        return false;
      }
      position += 2;
      continue;
    }
    return false;
  }
  true
}

fn is_ascii_keyword(name: &str, expected: &str) -> bool {
  name.eq_ignore_ascii_case(expected)
}

fn is_open_token(kind: TokenKind) -> bool {
  matches!(
    kind,
    TokenKind::Function
      | TokenKind::LeftParenthesis
      | TokenKind::LeftSquareBracket
      | TokenKind::LeftCurlyBracket
  )
}

fn is_close_token(kind: TokenKind) -> bool {
  matches!(
    kind,
    TokenKind::RightParenthesis | TokenKind::RightSquareBracket | TokenKind::RightCurlyBracket
  )
}

fn ident_like_range(token: Token) -> Option<Range> {
  match token.kind {
    TokenKind::Ident => Some(token.range),
    TokenKind::Function => Some(token.value_range),
    _ => None,
  }
}
