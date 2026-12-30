use smallvec::SmallVec;

use super::{
  LexDependencies, preceding_comment_range,
  properties::{is_reserved_container_query_ident, normalize_keyword},
  state::{AtRuleKind, ModeData, PureSelectorState, ScanContext, Scope, WarningHandler},
};
use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, dashed_ident_name, dashed_ident_name_start, strip_vendor_prefix,
  },
  dependency_types::{Dependency, LocalIdentKind, Range, Warning, WarningKind},
  lexer::{FunctionKind, Token, TokenFlags, TokenKind, TokenStream},
  parser::ComponentValues,
};

#[derive(Debug, Clone, Copy)]
struct DashedAtRuleSpec {
  kind: LocalIdentKind,
  dashed_message: &'static str,
  open_brace_message: &'static str,
  pure_global_message: &'static str,
}

enum AtRuleModeWrapper {
  Name { token: Token, is_function: bool },
  Invalid,
}

#[derive(Debug)]
pub(super) struct ImportData<'s> {
  pub(super) start: Pos,
  pub(super) magic_comments: Option<&'s str>,
  pub(super) prelude: ImportPrelude<'s>,
  pub(super) url: Option<&'s str>,
  pub(super) url_range: Option<Range>,
  pub(super) supports: ImportDataSupports<'s>,
  pub(super) layer: ImportDataLayer<'s>,
}

impl ImportData<'_> {
  pub(super) fn new(start: Pos) -> Self {
    Self {
      start,
      magic_comments: None,
      prelude: ImportPrelude::default(),
      url: None,
      url_range: None,
      supports: ImportDataSupports::None,
      layer: ImportDataLayer::None,
    }
  }

  pub(super) fn in_supports(&self) -> bool {
    matches!(self.supports, ImportDataSupports::InSupports { .. })
  }

  pub(super) fn layer_range(&self) -> Option<&Range> {
    let ImportDataLayer::EndLayer { range, .. } = &self.layer else {
      return None;
    };
    Some(range)
  }

  pub(super) fn supports_range(&self) -> Option<&Range> {
    let ImportDataSupports::EndSupports { range, .. } = &self.supports else {
      return None;
    };
    Some(range)
  }

  fn record_other_prelude(&mut self, start: Pos, end: Pos) {
    if !self.in_supports() && self.url.is_none() {
      self.prelude.push(ImportPreludeNode::Other {
        range: Range::new(start, end),
      });
    }
  }
}

#[derive(Debug, Default)]
pub(super) struct ImportPrelude<'s>(SmallVec<[ImportPreludeNode<'s>; 2]>);

impl<'s> ImportPrelude<'s> {
  pub(super) fn push(&mut self, node: ImportPreludeNode<'s>) {
    self.0.push(node);
  }

  pub(super) fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub(super) fn icss_import_url(&self) -> Option<(&'s str, &Range)> {
    let [ImportPreludeNode::IcssUrlCandidate { name, range }] = self.0.as_slice() else {
      return None;
    };
    Some((name, range))
  }

  pub(super) fn first_non_url_before(&self, url_range: &Range) -> Option<&Range> {
    self.0.iter().find_map(|node| {
      let range = node.range();
      if range.start >= url_range.start || matches!(node, ImportPreludeNode::Url { .. }) {
        None
      } else {
        Some(range)
      }
    })
  }
}

#[derive(Debug)]
pub(super) enum ImportPreludeNode<'s> {
  IcssUrlCandidate { name: &'s str, range: Range },
  Url { range: Range },
  Layer { range: Range },
  Supports { range: Range },
  Other { range: Range },
}

impl ImportPreludeNode<'_> {
  fn range(&self) -> &Range {
    match self {
      Self::IcssUrlCandidate { range, .. }
      | Self::Url { range }
      | Self::Layer { range }
      | Self::Supports { range }
      | Self::Other { range } => range,
    }
  }
}

#[derive(Debug)]
pub(super) enum ImportDataSupports<'s> {
  None,
  InSupports,
  EndSupports { value: &'s str, range: Range },
}

#[derive(Debug)]
pub(super) enum ImportDataLayer<'s> {
  None,
  EndLayer { value: &'s str, range: Range },
}

#[derive(Debug)]
enum ImportStackItem {
  Url {
    start: Pos,
    magic_comments: Option<Range>,
  },
  Layer {
    start: Pos,
    end: Pos,
  },
  Supports {
    start: Pos,
    end: Pos,
  },
  Paren,
  Square,
  Curly,
}

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  fn classify_at_rule(name: &str, flags: TokenFlags) -> AtRuleKind {
    let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
    let Some(name) = normalize_keyword(name, flags, &mut normalized) else {
      return AtRuleKind::Other;
    };
    match name {
      "@value" => AtRuleKind::Value,
      "@scope" => AtRuleKind::Scope,
      "@import" => AtRuleKind::Import,
      "@charset" => AtRuleKind::Charset,
      "@function" => AtRuleKind::Function,
      "@property" => AtRuleKind::Property,
      "@namespace" => AtRuleKind::Namespace,
      "@keyframes" => AtRuleKind::Keyframes,
      "@container" => AtRuleKind::Container,
      "@counter-style" => AtRuleKind::CounterStyle,
      "@font-palette-values" => AtRuleKind::FontPaletteValues,
      _ if name.strip_prefix('@').and_then(strip_vendor_prefix) == Some("keyframes") => {
        AtRuleKind::Keyframes
      }
      _ => AtRuleKind::Other,
    }
  }

  pub(super) fn get_media(&self, lexer: &Lexer<'s>, start: Pos, end: Pos) -> Option<&'s str> {
    let media = lexer.slice(start, end)?;
    let bytes = media.as_bytes();
    let mut position = 0;
    loop {
      while position < bytes.len() && bytes[position].is_ascii_whitespace() {
        position += 1;
      }
      if position + 1 < bytes.len() && bytes[position] == b'/' && bytes[position + 1] == b'*' {
        let Some(relative_end) = media[position + 2..].find("*/") else {
          break;
        };
        position += relative_end + 4;
        continue;
      }
      break;
    }
    if position == bytes.len() {
      return None;
    }
    Some(media)
  }

  /// Consume the next parser token unless it is a structural delimiter (`{`, `}`, `;`, `Eof`),
  /// which must remain in the stream for the main loop to track block depth and recovery.
  fn next_non_structural_token(stream: &mut TokenStream<'_, 's>) -> Token {
    let token = stream.peek_significant_skipping_comments(true).token;
    if !matches!(
      token.kind,
      TokenKind::LeftCurlyBracket
        | TokenKind::RightCurlyBracket
        | TokenKind::Semicolon
        | TokenKind::Eof
    ) {
      stream.next_parser_token();
    }
    token
  }

  fn lex_charset_at_rule(&mut self, stream: &mut TokenStream<'_, 's>, start: Pos) -> Option<()> {
    let string = stream.peek_significant_skipping_comments(true).token;
    if string.kind != TokenKind::QuotedString {
      return Self::skip_at_rule(stream, self.structural_block_depth > 0);
    }
    stream.next_parser_token();

    let next = stream.peek_significant_skipping_comments(true).token;
    if next.kind != TokenKind::Semicolon {
      return Self::skip_at_rule(stream, self.structural_block_depth > 0);
    }
    stream.next_parser_token();
    self
      .dependency_context
      .push_dependency(Dependency::Charset {
        value: stream.slice(string.value_range.start, string.value_range.end)?,
        range: Range::new(start, next.range.end),
      });
    Some(())
  }

  fn dashed_at_rule_spec(kind: AtRuleKind) -> Option<DashedAtRuleSpec> {
    match kind {
      AtRuleKind::Property => Some(DashedAtRuleSpec {
        kind: LocalIdentKind::Var,
        dashed_message: "Expected starts with '--' during parsing of '@property'",
        open_brace_message: "Expected '{' during parsing of '@property'",
        pure_global_message: "'@property :global' is not allowed in pure mode",
      }),
      AtRuleKind::FontPaletteValues => Some(DashedAtRuleSpec {
        kind: LocalIdentKind::FontPalette,
        dashed_message: "Expected starts with '--' during parsing of '@font-palette-values'",
        open_brace_message: "Expected '{' during parsing of '@font-palette-values'",
        pure_global_message: "'@font-palette-values :global' is not allowed in pure mode",
      }),
      _ => None,
    }
  }

  fn enter_at_rule_mode_wrapper(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    pure_global_message: &'static str,
    expected_pseudo_message: &'static str,
  ) -> Option<AtRuleModeWrapper> {
    let first = Self::next_non_structural_token(stream);
    if first.kind != TokenKind::Colon {
      return Some(AtRuleModeWrapper::Name {
        token: first,
        is_function: false,
      });
    }
    let pseudo_start = first.range.start;
    let pseudo_name = Self::next_non_structural_token(stream);
    let pseudo_end = if matches!(pseudo_name.kind, TokenKind::Ident | TokenKind::Function) {
      pseudo_name.range.end
    } else {
      first.range.end
    };
    let pseudo = stream.slice(pseudo_start, pseudo_end)?;
    if pseudo_name.kind == TokenKind::Function {
      self.handle_pseudo_function(stream, pseudo_start, pseudo_end)?;
    } else if pseudo_name.kind == TokenKind::Ident {
      self.handle_pseudo_class(stream, pseudo_start, pseudo_end)?;
    }
    let mode_data = self
      .mode_data
      .as_ref()
      .expect("CSS Modules mode data must exist while parsing an at-rule name");
    if mode_data.is_pure_mode()
      && !mode_data.is_pure_check_disabled()
      && (pseudo.eq_ignore_ascii_case(":global(") || pseudo.eq_ignore_ascii_case(":global"))
    {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(pseudo_start, pseudo_end),
        kind: WarningKind::NotPure {
          message: pure_global_message,
        },
      });
    }
    let is_function =
      pseudo.eq_ignore_ascii_case(":local(") || pseudo.eq_ignore_ascii_case(":global(");
    if !is_function
      && !pseudo.eq_ignore_ascii_case(":local")
      && !pseudo.eq_ignore_ascii_case(":global")
    {
      self.warn_unexpected(
        Range::new(pseudo_start, pseudo_end),
        expected_pseudo_message,
      );
      return Some(AtRuleModeWrapper::Invalid);
    }
    Some(AtRuleModeWrapper::Name {
      token: Self::next_non_structural_token(stream),
      is_function,
    })
  }

  fn exit_at_rule_mode_wrapper(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    restore_mode: bool,
    expected_rparen_message: &'static str,
  ) -> bool {
    let right_parenthesis = stream.peek_significant_skipping_comments(true).token;
    if right_parenthesis.kind != TokenKind::RightParenthesis {
      self.warn_unexpected(
        Range::new(right_parenthesis.range.start, right_parenthesis.range.end),
        expected_rparen_message,
      );
      return false;
    }
    stream.next_parser_token();
    self.push_empty_replace(Range::new(
      right_parenthesis.range.start,
      right_parenthesis.range.end,
    ));
    if restore_mode {
      self.balanced.pop(self.mode_data.as_mut());
    } else {
      let mode_data = self
        .mode_data
        .as_mut()
        .expect("CSS Modules mode data must exist while leaving an at-rule mode function");
      mode_data.inside_mode_function -= 1;
      self.balanced.pop_without_moda_data();
    }
    true
  }

  fn expect_at_rule_open_brace(&mut self, stream: &mut TokenStream<'_, 's>, message: &'static str) {
    let left_curly = stream.peek_significant_skipping_comments(true).token;
    if left_curly.kind != TokenKind::LeftCurlyBracket {
      self.warn_unexpected(
        Range::new(left_curly.range.start, left_curly.range.end),
        message,
      );
    }
  }

  fn lex_local_dashed_ident_decl(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    spec: DashedAtRuleSpec,
  ) -> Option<()> {
    let AtRuleModeWrapper::Name {
      token: name_token,
      is_function,
    } = self.enter_at_rule_mode_wrapper(stream, spec.pure_global_message, spec.dashed_message)?
    else {
      return Some(());
    };

    let start = name_token.range.start;
    let end = name_token.range.end;
    let raw_name = stream.slice(start, end)?;
    let name_start = if name_token.kind == TokenKind::Ident {
      dashed_ident_name_start(raw_name)
    } else {
      None
    };
    let Some(name_start) = name_start else {
      self.warn_unexpected(Range::new(start, (start + 2).min(end)), spec.dashed_message);
      return Some(());
    };
    let name = raw_name.get(name_start..)?;
    if !name.is_empty()
      && self
        .mode_data
        .as_ref()
        .expect("CSS Modules mode data must exist while parsing dashed ident at-rule")
        .is_current_local_mode()
    {
      self.push_local_ident_decl(spec.kind, name, Range::new(start, end));
    }
    if is_function
      && !self.exit_at_rule_mode_wrapper(
        stream,
        true,
        "Expected ')' during parsing of ':local(' or ':global('",
      )
    {
      return Some(());
    }
    self.expect_at_rule_open_brace(stream, spec.open_brace_message);
    Some(())
  }

  fn lex_local_keyframes_decl(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let AtRuleModeWrapper::Name {
      token: name_token,
      is_function,
    } = self.enter_at_rule_mode_wrapper(
      stream,
      "'@keyframes :global' is not allowed in pure mode",
      "Expected ':local', ':local()', ':global', or ':global()' during parsing of '@keyframes' name",
    )?
    else {
      return Some(());
    };

    let start = name_token.range.start;
    if name_token.kind != TokenKind::Ident {
      self.warn_unexpected(
        Range::new(start, start.saturating_add(2).min(stream.source_end())),
        "Expected ident during parsing of '@keyframes' name",
      );
      return Some(());
    }
    let end = name_token.range.end;
    let name = stream.slice(start, end)?;
    if self
      .mode_data
      .as_ref()
      .expect("CSS Modules mode data must exist while parsing keyframes")
      .is_current_local_mode()
    {
      self.push_local_ident_decl(LocalIdentKind::Keyframes, name, Range::new(start, end));
    } else if self.contains_icss_symbol(name) {
      self
        .dependency_context
        .push_dependency(Dependency::ICSSSymbol {
          name,
          range: Range::new(start, end),
        });
    }
    if is_function
      && !self.exit_at_rule_mode_wrapper(
        stream,
        false,
        "Expected ')' during parsing of '@keyframes :local(' or '@keyframes :global('",
      )
    {
      return Some(());
    }
    self.expect_at_rule_open_brace(stream, "Expected '{' during parsing of '@keyframes'");
    Some(())
  }

  fn lex_local_counter_style_decl(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let name_token = Self::next_non_structural_token(stream);
    let start = name_token.range.start;
    if name_token.kind != TokenKind::Ident {
      self.warn_unexpected(
        Range::new(start, name_token.range.end),
        "Expected ident during parsing of '@counter-style'",
      );
      return Some(());
    }
    let end = name_token.range.end;
    let name = stream.slice(start, end)?;
    if self
      .mode_data
      .as_ref()
      .expect("CSS Modules mode data must exist while parsing a counter-style")
      .is_current_local_mode()
    {
      self.push_local_ident_decl(LocalIdentKind::CounterStyle, name, Range::new(start, end));
    } else if self.contains_icss_symbol(name) {
      self
        .dependency_context
        .push_dependency(Dependency::ICSSSymbol {
          name,
          range: Range::new(start, end),
        });
    }
    self.expect_at_rule_open_brace(stream, "Expected '{' during parsing of '@counter-style'");
    Some(())
  }

  fn lex_local_container_at_rule(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let name_token = stream.peek_significant_skipping_comments(true).token;
    if name_token.kind != TokenKind::Ident {
      return Some(());
    }
    stream.next_parser_token();
    let start = name_token.range.start;
    let end = name_token.range.end;
    let ident = stream.slice(start, end)?;
    if is_reserved_container_query_ident(ident, name_token.flags) {
      return Some(());
    }
    if self
      .mode_data
      .as_ref()
      .expect("CSS Modules mode data must exist while parsing a container")
      .is_current_local_mode()
    {
      self.push_local_ident(LocalIdentKind::Container, ident, Range::new(start, end));
    } else if self.contains_icss_symbol(ident) {
      self
        .dependency_context
        .push_dependency(Dependency::ICSSSymbol {
          name: ident,
          range: Range::new(start, end),
        });
    }
    Some(())
  }

  fn lex_local_function_decl(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let AtRuleModeWrapper::Name {
      token: name_token,
      is_function,
    } = self.enter_at_rule_mode_wrapper(
      stream,
      "'@function :global' is not allowed in pure mode",
      "Expected ':local', ':local()', ':global', or ':global()' during parsing of '@function' name",
    )?
    else {
      return Some(());
    };

    let name_range = if name_token.kind == TokenKind::Function {
      name_token.value_range
    } else {
      name_token.range
    };
    let start = name_range.start;
    let end = name_range.end;
    let name = stream.slice_trusted(start, end);
    if name_token.kind != TokenKind::Ident && name_token.kind != TokenKind::Function
      || !name.starts_with("--")
    {
      self.warn_unexpected(
        Range::new(start, start.saturating_add(2).min(stream.source_end())),
        "Expected starts with '--' during parsing of '@function' name",
      );
      return Some(());
    }
    if self
      .mode_data
      .as_ref()
      .expect("CSS Modules mode data must exist while parsing a function")
      .is_current_local_mode()
      && let Some(name) = dashed_ident_name(stream.slice(start, end)?)
    {
      self.push_local_ident_decl(LocalIdentKind::Function, name, Range::new(start, end));
    }

    if is_function
      && !self.exit_at_rule_mode_wrapper(
        stream,
        false,
        "Expected ')' during parsing of '@function :local(' or '@function :global('",
      )
    {
      return Some(());
    }

    if name_token.kind == TokenKind::Function {
      return Some(());
    }
    let left_parenthesis = stream.peek_significant_skipping_comments(true).token;
    if left_parenthesis.kind != TokenKind::LeftParenthesis {
      self.warn_unexpected(
        Range::new(left_parenthesis.range.start, left_parenthesis.range.end),
        "Expected '(' during parsing of '@function'",
      );
    }
    Some(())
  }

  /// Consume an ignored at-rule prelude and optional `{ ... }` block per CSS Syntax Level 3.
  /// Only leaves an outer closing `}` in the stream when inside an enclosing CSS block;
  /// at stylesheet top level a stray `}` remains part of the prelude.
  fn skip_at_rule(stream: &mut TokenStream<'_, 's>, in_block: bool) -> Option<()> {
    let mut components = ComponentValues::default();
    loop {
      let kind = stream.peek(false).token.kind;
      match kind {
        TokenKind::Eof => return None,
        TokenKind::Semicolon if !components.is_nested() => {
          stream.next(false);
          return Some(());
        }
        TokenKind::RightCurlyBracket if in_block && !components.is_nested() => {
          return Some(());
        }
        TokenKind::LeftCurlyBracket if !components.is_nested() => {
          stream.next(false);
          return Self::skip_curly_block(stream);
        }
        _ => {
          stream.next(false);
          components.consume(kind);
        }
      }
    }
  }

  /// Consume the remainder of a `{ ... }` block after its opening `{` has been consumed.
  pub(super) fn skip_curly_block(stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let mut components = ComponentValues::default();
    components.consume(TokenKind::LeftCurlyBracket);
    while components.is_nested() {
      match stream.next(false).token.kind {
        TokenKind::Eof => return None,
        kind => components.consume(kind),
      }
    }
    Some(())
  }

  pub(super) fn restore_scan_context_for_scope(&mut self, stream: &mut TokenStream<'_, 's>) {
    match self.scope {
      Scope::TopLevel => {
        self.set_scan_context(stream, ScanContext::TopLevel);
        self.is_next_rule_prelude = true;
      }
      Scope::InBlock => {
        self.set_scan_context(stream, ScanContext::BlockItem);
      }
    }
  }

  pub(super) fn handle_import_url(
    handle_warning: &mut WarningHandler<'s, W>,
    import_data: &mut ImportData<'s>,
    lexer: &Lexer<'s>,
    start: Pos,
    end: Pos,
    content_start: Pos,
    content_end: Pos,
  ) -> Option<()> {
    if import_data.in_supports() {
      return Some(());
    }
    if import_data.url.is_some() {
      handle_warning.handle_warning(Warning {
        range: Range::new(import_data.start, end),
        kind: WarningKind::DuplicateUrl {
          when: lexer.slice(import_data.start, end)?,
        },
      });
      return Some(());
    }
    let value = lexer.slice(content_start, content_end)?;
    let magic_comments = Self::magic_comments_before(lexer, start);
    import_data.prelude.push(ImportPreludeNode::Url {
      range: Range::new(start, end),
    });
    import_data.url = Some(value);
    import_data.url_range = Some(Range::new(start, end));
    import_data.magic_comments = magic_comments;
    Some(())
  }

  pub(super) fn handle_import_string(
    handle_warning: &mut WarningHandler<'s, W>,
    import_data: &mut ImportData<'s>,
    lexer: &Lexer<'s>,
    start: Pos,
    end: Pos,
    inside_url: bool,
    url_magic_comments: Option<Range>,
  ) -> Option<()> {
    // Do not parse URLs in `supports(...)`.
    if import_data.in_supports() {
      return Some(());
    }
    // Do not parse other strings if we already have a URL.
    if !inside_url && import_data.url.is_some() {
      return Some(());
    }
    if inside_url && import_data.url.is_some() {
      handle_warning.handle_warning(Warning {
        range: Range::new(import_data.start, end),
        kind: WarningKind::DuplicateUrl {
          when: lexer.slice(import_data.start, end)?,
        },
      });
      return Some(());
    }

    let mut magic_comments = Self::magic_comments_before(lexer, start);
    if magic_comments.is_none()
      && let Some(range) = url_magic_comments
    {
      magic_comments = lexer.slice(range.start, range.end);
    }

    let value = lexer.slice(start + 1, end.saturating_sub(1))?;
    import_data.url = Some(value);
    import_data.magic_comments = magic_comments;
    // For url("inside_url") url_range will be determined in right_parenthesis
    if !inside_url {
      import_data.prelude.push(ImportPreludeNode::Url {
        range: Range::new(start, end),
      });
      import_data.url_range = Some(Range::new(start, end));
    }
    Some(())
  }

  pub(super) fn handle_import_function(
    import_data: &mut ImportData<'s>,
    stream: &mut TokenStream<'_, 's>,
    function: FunctionKind,
    at_import_top_level: bool,
    start: Pos,
    end: Pos,
    magic_comments: Option<Range>,
  ) -> Option<bool> {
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
    }

    let layer_end = at_import_top_level && function == FunctionKind::Layer;
    let supports_end = at_import_top_level && function == FunctionKind::Supports;
    if layer_end || supports_end {
      let Some(close) = stream.fast_forward(TokenKind::RightParenthesis) else {
        return Some(false);
      };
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
      return Some(true);
    }
    Some(false)
  }

  pub(super) fn handle_import_ident(
    import_data: &mut ImportData<'s>,
    stream: &TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) {
    if import_data.in_supports() {
      return;
    }

    let ident = stream.slice_trusted(start, end);
    if ident.eq_ignore_ascii_case("layer") {
      import_data.prelude.push(ImportPreludeNode::Layer {
        range: Range::new(start, end),
      });
      import_data.layer = ImportDataLayer::EndLayer {
        value: "",
        range: Range::new(start, end),
      };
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

  pub(super) fn finish_import_at_rule(
    &mut self,
    lexer: &Lexer<'s>,
    import_data: &ImportData<'s>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let Some(url) = import_data.url else {
      if let Some((name, name_range)) = import_data.prelude.icss_import_url() {
        self
          .dependency_context
          .push_dependency(Dependency::ICSSImportUrl {
            name,
            range: Range::new(import_data.start, end),
            name_range: *name_range,
          });
        return Some(());
      }
      self.handle_warning.handle_warning(Warning {
        range: Range::new(import_data.start, end),
        kind: WarningKind::ExpectedUrl {
          when: lexer.slice(import_data.start, end)?,
        },
      });
      return Some(());
    };
    let Some(url_range) = &import_data.url_range else {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(start, end),
        kind: WarningKind::Unexpected {
          message: "Unexpected ';' during parsing of '@import url()'",
        },
      });
      return Some(());
    };
    if let Some(range) = import_data.prelude.first_non_url_before(url_range) {
      self.handle_warning.handle_warning(Warning {
        range: *url_range,
        kind: WarningKind::ExpectedUrlBefore {
          when: lexer.slice(range.start, url_range.end)?,
        },
      });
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
      return Some(());
    }
    let last_end = import_data
      .supports_range()
      .or_else(|| import_data.layer_range())
      .unwrap_or(url_range)
      .end;
    let media = self.get_media(lexer, last_end, start.max(last_end));
    self.dependency_context.push_import(
      url,
      Range::new(import_data.start, end),
      layer,
      supports,
      media,
      import_data.magic_comments,
    );
    Some(())
  }

  fn lex_import_at_rule(&mut self, stream: &mut TokenStream<'_, 's>, start: Pos) -> Option<()> {
    let mut import_data = ImportData::new(start);
    let mut stack: SmallVec<[ImportStackItem; 4]> = SmallVec::new();

    loop {
      let item = stream.next(false);
      let token = item.token;
      let tok_start = token.range.start;
      let tok_end = token.range.end;
      match token.kind {
        TokenKind::Eof => {
          if stack.is_empty() {
            self.finish_import_at_rule(
              stream.lexer(),
              &import_data,
              item.leading.range.start,
              tok_end,
            );
          }
          return None;
        }
        TokenKind::Semicolon => {
          return self.finish_import_at_rule(stream.lexer(), &import_data, tok_start, tok_end);
        }
        TokenKind::LeftCurlyBracket => {
          if stack.is_empty() {
            return Self::skip_curly_block(stream);
          }
          stack.push(ImportStackItem::Curly);
        }
        TokenKind::RightCurlyBracket if matches!(stack.last(), Some(ImportStackItem::Curly)) => {
          stack.pop();
        }
        TokenKind::LeftParenthesis => {
          if stack.is_empty() {
            import_data.record_other_prelude(tok_start, tok_end);
          }
          stack.push(ImportStackItem::Paren);
        }
        TokenKind::RightParenthesis
          if !matches!(
            stack.last(),
            Some(ImportStackItem::Curly | ImportStackItem::Square) | None
          ) =>
        {
          let Some(last) = stack.pop() else {
            continue;
          };
          let not_in_supports = !import_data.in_supports();
          match last {
            ImportStackItem::Url { start, .. } if not_in_supports => {
              import_data.url_range = Some(Range::new(start, tok_end));
            }
            ImportStackItem::Layer { start, end } if not_in_supports => {
              import_data.layer = ImportDataLayer::EndLayer {
                value: stream.slice(end, tok_end - 1)?,
                range: Range::new(start, tok_end),
              };
            }
            ImportStackItem::Supports { start, end } => {
              import_data.supports = ImportDataSupports::EndSupports {
                value: stream.slice(end, tok_end - 1)?,
                range: Range::new(start, tok_end),
              };
            }
            _ => {}
          }
        }
        TokenKind::LeftSquareBracket => {
          if stack.is_empty() {
            import_data.record_other_prelude(tok_start, tok_end);
          }
          stack.push(ImportStackItem::Square);
        }
        TokenKind::RightSquareBracket if matches!(stack.last(), Some(ImportStackItem::Square)) => {
          stack.pop();
        }
        TokenKind::Function => {
          let function = stream.function_kind();
          let at_import_top_level = stack.is_empty();
          let magic_comments = (at_import_top_level && function == FunctionKind::Url)
            .then(|| preceding_comment_range(stream.slice_trusted(0, tok_start)))
            .flatten();
          if Self::handle_import_function(
            &mut import_data,
            stream,
            function,
            at_import_top_level,
            tok_start,
            tok_end,
            magic_comments,
          )? {
            continue;
          }
          let item = if at_import_top_level {
            match function {
              FunctionKind::Url => ImportStackItem::Url {
                start: tok_start,
                magic_comments,
              },
              FunctionKind::Layer => ImportStackItem::Layer {
                start: tok_start,
                end: tok_end,
              },
              FunctionKind::Supports => ImportStackItem::Supports {
                start: tok_start,
                end: tok_end,
              },
              _ => ImportStackItem::Paren,
            }
          } else {
            ImportStackItem::Paren
          };
          stack.push(item);
        }
        TokenKind::Url if stack.is_empty() => {
          Self::handle_import_url(
            &mut self.handle_warning,
            &mut import_data,
            stream.lexer(),
            tok_start,
            tok_end,
            token.value_range.start,
            token.value_range.end,
          )?;
        }
        TokenKind::QuotedString => {
          let (inside_url, url_magic_comments) = match stack.last() {
            Some(ImportStackItem::Url { magic_comments, .. }) => (true, *magic_comments),
            None => (false, None),
            _ => continue,
          };
          Self::handle_import_string(
            &mut self.handle_warning,
            &mut import_data,
            stream.lexer(),
            tok_start,
            tok_end,
            inside_url,
            url_magic_comments,
          )?;
        }
        TokenKind::Ident if stack.is_empty() => {
          Self::handle_import_ident(&mut import_data, stream, tok_start, tok_end);
        }
        TokenKind::WhiteSpace | TokenKind::Comment | TokenKind::BadComment => {}
        _ if stack.is_empty() => import_data.record_other_prelude(tok_start, tok_end),
        _ => {}
      }
    }
  }

  /// Skip only the immediate `url(...)` resource argument of an ignored
  /// `@import` / `@namespace` token (plus an optional `@namespace` prefix ident
  /// when directly followed by `url(...)`), leaving any subsequent tokens in
  /// the surrounding prelude untouched.
  fn skip_ignored_at_rule_url_argument(
    &self,
    stream: &mut TokenStream<'_, 's>,
    kind: AtRuleKind,
  ) -> Option<()> {
    let keep_comments = self.mode_data.as_ref().is_some_and(ModeData::is_pure_mode);
    let (first, first_fn) = stream.peek_nth_significant_skipping_comments(0);
    let consume_url_function = if first.kind == TokenKind::Url {
      stream.next_parser_token();
      return Some(());
    } else if first.kind == TokenKind::Function && first_fn == FunctionKind::Url {
      true
    } else if kind == AtRuleKind::Namespace && first.kind == TokenKind::Ident {
      let (second, second_fn) = stream.peek_nth_significant_skipping_comments(1);
      if second.kind == TokenKind::Url {
        stream.next_parser_token();
        stream.next_parser_token();
        return Some(());
      } else if second.kind == TokenKind::Function && second_fn == FunctionKind::Url {
        stream.next_parser_token();
        true
      } else {
        false
      }
    } else {
      false
    };
    if !consume_url_function {
      return Some(());
    }
    stream.next_parser_token();
    let mut components = ComponentValues::default();
    components.consume(TokenKind::Function);
    while components.is_nested() {
      match stream.peek_next_kind(keep_comments) {
        TokenKind::Eof => return None,
        TokenKind::LeftCurlyBracket | TokenKind::RightCurlyBracket | TokenKind::Semicolon
          if components.depth() == 1 =>
        {
          return Some(());
        }
        kind => {
          stream.next(keep_comments);
          components.consume(kind);
        }
      }
    }
    Some(())
  }

  pub(super) fn handle_at_keyword(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
    flags: TokenFlags,
  ) -> Option<()> {
    let name = stream.slice_trusted(start, end);
    let kind = Self::classify_at_rule(name, flags);
    if self.selector_square_depth != 0
      || self.balanced.last_component().is_some()
      || !matches!(
        self.scan_context,
        ScanContext::TopLevel | ScanContext::BlockItem
      )
    {
      if matches!(kind, AtRuleKind::Import | AtRuleKind::Namespace) {
        return self.skip_ignored_at_rule_url_argument(stream, kind);
      }
      return Some(());
    }
    if kind == AtRuleKind::Namespace {
      self.handle_warning.handle_warning(Warning {
        range: Range::new(start, end),
        kind: WarningKind::NamespaceNotSupportedInBundledCss,
      });
      Self::skip_at_rule(stream, self.structural_block_depth > 0)?;
      self.restore_scan_context_for_scope(stream);
      return Some(());
    }
    if kind == AtRuleKind::Import {
      if !self.allow_import_at_rule {
        self.handle_warning.handle_warning(Warning {
          range: Range::new(start, end),
          kind: WarningKind::NotPrecededAtImport,
        });
        Self::skip_at_rule(stream, self.structural_block_depth > 0)?;
        self.restore_scan_context_for_scope(stream);
        return Some(());
      }
      self.lex_import_at_rule(stream, start)?;
      self.set_scan_context(stream, ScanContext::TopLevel);
      self.is_next_rule_prelude = true;
      return Some(());
    }
    self.set_scan_context(stream, ScanContext::AtRule(kind));
    if kind == AtRuleKind::Charset {
      self.lex_charset_at_rule(stream, start)?;
      self.restore_scan_context_for_scope(stream);
    } else if self.mode_data.is_some() {
      let mut can_contain_rules = true;
      if kind == AtRuleKind::Value {
        self.lex_value_at_rule(stream, start)?;
        can_contain_rules = false;
        self.set_scan_context(stream, ScanContext::TopLevel);
        self.is_next_rule_prelude = true;
      } else if kind == AtRuleKind::Keyframes {
        self.lex_local_keyframes_decl(stream)?;
      } else if kind == AtRuleKind::Container {
        self.lex_local_container_at_rule(stream)?;
      } else if kind == AtRuleKind::Function {
        self.lex_local_function_decl(stream)?;
      } else if kind == AtRuleKind::CounterStyle {
        self.lex_local_counter_style_decl(stream)?;
      } else if let Some(spec) = Self::dashed_at_rule_spec(kind) {
        self.lex_local_dashed_ident_decl(stream, spec)?;
      } else {
        self.is_next_rule_prelude = kind == AtRuleKind::Scope;
        if self.is_next_rule_prelude {
          self.set_scan_context(stream, ScanContext::ScopePrelude);
        }
      }

      let mode_data = self
        .mode_data
        .as_mut()
        .expect("CSS Modules mode data must exist while handling an at-rule");
      if can_contain_rules && self.block_nesting_level == 0 {
        mode_data.composes_local_classes.find_at_keyword();
      }

      if mode_data.is_pure_mode() {
        mode_data.pure_selector = if kind == AtRuleKind::Value {
          PureSelectorState::Global(stream.consumed_pos())
        } else {
          PureSelectorState::Pure
        };
      }
    }
    Some(())
  }
}
