//! Streaming CSS dependency state machine.

use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, dashed_ident_name, dashed_ident_name_start, decode_css_keyword,
    is_css_modules_magic_comment, is_css_modules_pure_magic_comment, is_css_space_byte,
    is_css_white_space_char, lowercase_ascii_keyword, strip_vendor_prefix,
  },
  dependency_types::{
    Dependency, DependencyContext, DependencyListRange, LocalIdentKind, Mode, Range, UrlRangeKind,
    ValueAtRuleImportItem, Warning, WarningKind,
  },
  lexer::{FunctionKind, Token, TokenFlags, TokenKind, TokenStream},
  parser::{BlockItemKind, BlockItemProgress, RecoveryBoundary, resolve_block_item},
};

#[derive(Debug)]
enum Scope<'s> {
  TopLevel,
  InBlock,
  InAtImport(ImportData<'s>),
  AtImportInvalid,
  AtNamespaceInvalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanContext {
  TopLevel,
  BlockItem,
  Selector,
  ScopePrelude,
  DeclarationName,
  GenericValue,
  SpecialValue(PropertyKind),
  AtRule(AtRuleKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PropertyKind {
  #[default]
  Generic,
  Animation,
  ListStyle,
  ListStyleType,
  FontPalette,
  Container,
  GridGeneric,
  GridTemplateLike,
  GridTemplateAreas,
  ViewTransitionName,
  ViewTransitionGroup,
  ViewTransitionClass,
  Composes,
  CustomProperty,
}

const _: () = assert!(std::mem::size_of::<PropertyKind>() == 1);
const _: () = assert!(std::mem::size_of::<ScanContext>() == 2);

impl PropertyKind {
  #[inline]
  const fn is_grid(self) -> bool {
    matches!(
      self,
      Self::GridGeneric | Self::GridTemplateLike | Self::GridTemplateAreas
    )
  }

  #[inline]
  const fn is_view_transition(self) -> bool {
    matches!(
      self,
      Self::ViewTransitionName | Self::ViewTransitionGroup | Self::ViewTransitionClass
    )
  }

  #[inline]
  const fn view_transition(self) -> Option<ViewTransitionProperty> {
    match self {
      Self::ViewTransitionName => Some(ViewTransitionProperty::Name),
      Self::ViewTransitionGroup => Some(ViewTransitionProperty::Group),
      Self::ViewTransitionClass => Some(ViewTransitionProperty::Class),
      _ => None,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewTransitionProperty {
  Name,
  Group,
  Class,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectorIdentKind {
  Class,
  Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtRuleKind {
  Namespace,
  Import,
  Charset,
  Value,
  Keyframes,
  Container,
  Function,
  Property,
  CounterStyle,
  FontPaletteValues,
  Scope,
  Other,
}

#[derive(Debug, Clone, Copy)]
struct DashedAtRuleSpec {
  kind: LocalIdentKind,
  dashed_message: &'static str,
  open_brace_message: &'static str,
}

impl ScanContext {
  fn scans_selectors(self) -> bool {
    matches!(self, Self::Selector | Self::ScopePrelude)
  }

  fn for_property(property: PropertyKind) -> Self {
    if property == PropertyKind::Generic {
      Self::GenericValue
    } else {
      Self::SpecialValue(property)
    }
  }
}

#[derive(Debug)]
struct ImportData<'s> {
  start: Pos,
  magic_comments: Option<&'s str>,
  prelude: ImportPrelude<'s>,
  url: Option<&'s str>,
  url_flags: TokenFlags,
  url_range: Option<Range>,
  supports: ImportDataSupports<'s>,
  layer: ImportDataLayer<'s>,
}

impl ImportData<'_> {
  pub fn new(start: Pos) -> Self {
    Self {
      start,
      magic_comments: None,
      prelude: ImportPrelude::default(),
      url: None,
      url_flags: TokenFlags::ascii(),
      url_range: None,
      supports: ImportDataSupports::None,
      layer: ImportDataLayer::None,
    }
  }

  pub fn in_supports(&self) -> bool {
    matches!(self.supports, ImportDataSupports::InSupports { .. })
  }

  pub fn layer_range(&self) -> Option<&Range> {
    let ImportDataLayer::EndLayer { range, .. } = &self.layer else {
      return None;
    };
    Some(range)
  }

  pub fn supports_range(&self) -> Option<&Range> {
    let ImportDataSupports::EndSupports { range, .. } = &self.supports else {
      return None;
    };
    Some(range)
  }
}

#[derive(Debug, Default)]
struct ImportPrelude<'s>(SmallVec<[ImportPreludeNode<'s>; 2]>);

impl<'s> ImportPrelude<'s> {
  pub fn push(&mut self, node: ImportPreludeNode<'s>) {
    self.0.push(node);
  }

  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub fn icss_import_url(&self) -> Option<(&'s str, &Range)> {
    let [ImportPreludeNode::IcssUrlCandidate { name, range }] = self.0.as_slice() else {
      return None;
    };
    Some((name, range))
  }

  pub fn first_non_url_before(&self, url_range: &Range) -> Option<&Range> {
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
enum ImportPreludeNode<'s> {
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
enum ImportDataSupports<'s> {
  None,
  InSupports,
  EndSupports { value: &'s str, range: Range },
}

#[derive(Debug)]
enum ImportDataLayer<'s> {
  None,
  EndLayer { value: &'s str, range: Range },
}

#[derive(Debug, Default)]
struct BalancedStack(SmallVec<[BalancedItem; 3]>);

impl BalancedStack {
  #[inline]
  pub fn len(&self) -> usize {
    self.0.len()
  }

  #[inline]
  pub fn last(&self) -> Option<&BalancedItem> {
    self.0.last()
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  fn last_component(&self) -> Option<&BalancedItem> {
    self.0.iter().rev().find(|item| !item.kind.is_mode_class())
  }

  #[inline]
  pub fn push(&mut self, item: BalancedItem, mode_data: Option<&mut ModeData>) {
    if let Some(mode_data) = mode_data {
      if item.kind.is_mode_local() {
        mode_data.set_current_mode(Mode::Local);
      } else if item.kind.is_mode_global() {
        mode_data.set_current_mode(Mode::Global);
      }

      if item.kind.is_mode_function() {
        mode_data.inside_mode_function += 1;
      } else if item.kind.is_mode_class() {
        mode_data.inside_mode_class += 1;
      }
    }
    self.0.push(item);
  }

  #[inline]
  pub fn pop(&mut self, mode_data: Option<&mut ModeData>) -> Option<BalancedItem> {
    let item = self.0.pop()?;
    if let Some(mode_data) = mode_data {
      if item.kind.is_mode_function() {
        mode_data.inside_mode_function -= 1;
      } else if item.kind.is_mode_class() {
        mode_data.inside_mode_class -= 1;
      }
      self.update_current_mode(mode_data);
    }
    Some(item)
  }

  #[inline]
  pub fn pop_without_moda_data(&mut self) -> Option<BalancedItem> {
    self.0.pop()
  }

  pub fn pop_mode_pseudo_class(&mut self, mode_data: &mut ModeData) {
    loop {
      if let Some(last) = self.0.last()
        && last.kind.is_mode_class()
      {
        mode_data.inside_mode_class -= 1;
        self.0.pop();
        continue;
      }
      break;
    }
    self.update_current_mode(mode_data);
  }

  pub fn update_current_mode(&self, mode_data: &mut ModeData) {
    mode_data.set_current_mode(self.topmost_mode(mode_data));
  }

  pub fn update_property_mode(&self, mode_data: &mut ModeData) {
    mode_data.set_property_mode(self.topmost_mode(mode_data));
  }

  fn topmost_mode(&self, mode_data: &ModeData) -> Mode {
    let mut iter = self.0.iter();
    loop {
      if let Some(last) = iter.next_back() {
        if last.kind.is_mode_local() {
          return Mode::Local;
        } else if last.kind.is_mode_global() {
          return Mode::Global;
        }
      } else {
        return mode_data.default_mode();
      }
    }
  }
}

#[derive(Debug)]
struct BalancedItem {
  kind: BalancedItemKind,
  range: Range,
  magic_comments: Option<Range>,
}

impl BalancedItem {
  #[inline]
  fn new(kind: BalancedItemKind, start: Pos, end: Pos) -> Self {
    Self {
      kind,
      range: Range::new(start, end),
      magic_comments: None,
    }
  }

  #[inline]
  pub fn new_mode_class(local: bool, start: Pos, end: Pos) -> Self {
    let kind = if local {
      BalancedItemKind::LocalClass
    } else {
      BalancedItemKind::GlobalClass
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub fn new_function(kind: FunctionKind, start: Pos, end: Pos) -> Self {
    let kind = if kind.tracks_balanced_function() {
      BalancedItemKind::Function(kind)
    } else {
      BalancedItemKind::Other
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub fn new_pseudo_function(kind: FunctionKind, start: Pos, end: Pos) -> Self {
    let kind = match kind {
      FunctionKind::Local => BalancedItemKind::LocalFn,
      FunctionKind::Global => BalancedItemKind::GlobalFn,
      _ => BalancedItemKind::Other,
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub fn new_other(start: Pos, end: Pos) -> Self {
    Self::new(BalancedItemKind::Other, start, end)
  }

  #[inline]
  pub fn new_square(start: Pos, end: Pos) -> Self {
    Self::new(BalancedItemKind::Square, start, end)
  }

  #[inline]
  pub fn new_curly(start: Pos, end: Pos) -> Self {
    Self::new(BalancedItemKind::Curly, start, end)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BalancedItemKind {
  Function(FunctionKind),
  ViewTransition,
  LocalFn,
  GlobalFn,
  LocalClass,
  GlobalClass,
  Curly,
  Square,
  Other,
}

impl BalancedItemKind {
  #[inline]
  pub const fn is_mode_local(self) -> bool {
    matches!(self, Self::LocalFn | Self::LocalClass)
  }

  #[inline]
  pub const fn is_mode_global(self) -> bool {
    matches!(self, Self::GlobalFn | Self::GlobalClass)
  }

  #[inline]
  pub const fn is_mode_function(self) -> bool {
    matches!(self, Self::LocalFn | Self::GlobalFn)
  }

  #[inline]
  pub const fn is_mode_class(self) -> bool {
    matches!(self, Self::LocalClass | Self::GlobalClass)
  }

  #[inline]
  pub const fn is_url_like(self) -> bool {
    matches!(
      self,
      Self::Function(FunctionKind::Url | FunctionKind::ImageSet)
    )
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PureSelectorState {
  Pure,
  Global(Pos),
  ViewTransition(Pos),
}

impl PureSelectorState {
  fn global_start(self) -> Option<Pos> {
    match self {
      Self::Pure => None,
      Self::Global(start) | Self::ViewTransition(start) => Some(start),
    }
  }

  fn passes_block_purity(self) -> bool {
    !matches!(self, Self::Global(_))
  }
}

#[derive(Debug)]
pub struct ModeData<'s> {
  default: Mode,
  current: Mode,
  property: Mode,
  resulting_global: Option<Pos>,
  pure_selector: PureSelectorState,
  // Count open braces from the outermost local style rule or @keyframes.
  // The nesting level used for composes skips grouping at-rules.
  pure_block_depth: u32,
  pure_no_check: bool,
  pure_ignore_pending: bool,
  pure_ignored_block_nesting_level: Option<u32>,
  composes_local_classes: ComposesLocalClasses<'s>,
  inside_mode_function: u32,
  inside_mode_class: u32,
}

impl ModeData<'_> {
  pub fn new(default: Mode) -> Self {
    Self {
      default,
      current: default,
      property: default,
      resulting_global: None,
      pure_selector: PureSelectorState::Global(0),
      pure_block_depth: 0,
      pure_no_check: false,
      pure_ignore_pending: false,
      pure_ignored_block_nesting_level: None,
      composes_local_classes: ComposesLocalClasses::default(),
      inside_mode_function: 0,
      inside_mode_class: 0,
    }
  }

  pub fn is_pure_mode(&self) -> bool {
    matches!(self.default, Mode::Pure)
  }

  fn mark_pure_view_transition(&mut self) {
    if let PureSelectorState::Global(start) = self.pure_selector {
      self.pure_selector = PureSelectorState::ViewTransition(start);
    }
  }

  pub fn mark_pure_ignore(&mut self) {
    if self.is_pure_mode() {
      self.pure_ignore_pending = true;
    }
  }

  pub fn mark_pure_no_check(&mut self) {
    if self.is_pure_mode() {
      self.pure_no_check = true;
    }
  }

  pub fn is_pure_check_disabled(&self) -> bool {
    self.pure_no_check
      || self.pure_ignore_pending
      || self.pure_ignored_block_nesting_level.is_some()
  }

  fn should_check_selector_purity(&self) -> bool {
    self.is_pure_mode() && self.pure_block_depth == 0 && !self.is_pure_check_disabled()
  }

  pub fn enter_block(&mut self, block_nesting_level: u32) {
    if self.pure_ignore_pending {
      self.pure_ignore_pending = false;
      if self.pure_ignored_block_nesting_level.is_none() {
        self.pure_ignored_block_nesting_level = Some(block_nesting_level);
      }
    }
  }

  pub fn clear_pure_ignore_pending(&mut self) {
    self.pure_ignore_pending = false;
  }

  pub fn exit_block(&mut self, block_nesting_level: u32) {
    if self
      .pure_ignored_block_nesting_level
      .is_some_and(|level| block_nesting_level < level)
    {
      self.pure_ignored_block_nesting_level = None;
    }
  }

  pub fn is_current_local_mode(&self) -> bool {
    match self.current {
      Mode::Local | Mode::Pure => true,
      Mode::Global | Mode::Css => false,
    }
  }

  pub fn is_property_local_mode(&self) -> bool {
    match self.property {
      Mode::Local | Mode::Pure => true,
      Mode::Global | Mode::Css => false,
    }
  }

  pub fn default_mode(&self) -> Mode {
    self.default
  }

  pub fn set_current_mode(&mut self, mode: Mode) {
    self.current = mode;
  }

  pub fn set_property_mode(&mut self, mode: Mode) {
    self.property = mode;
  }

  pub fn is_inside_mode_function(&self) -> bool {
    self.inside_mode_function > 0
  }

  pub fn is_inside_mode_class(&self) -> bool {
    self.inside_mode_class > 0
  }

  pub fn is_mode_explicit(&self) -> bool {
    self.is_inside_mode_function() || self.is_inside_mode_class()
  }
}

#[derive(Debug, Default, Clone)]
struct ComposesLocalClasses<'s> {
  is_single: SingleLocalClass,
  local_classes: SmallVec<[&'s str; 2]>,
}

impl<'s> ComposesLocalClasses<'s> {
  pub fn get_valid_local_classes(&mut self, lexer: &Lexer<'s>) -> Option<SmallVec<[&'s str; 2]>> {
    if let SingleLocalClass::Single(range) = &self.is_single {
      let mut local_classes = self.local_classes.clone();
      local_classes.push(lexer.slice(range.start, range.end)?);
      Some(local_classes)
    } else {
      self.reset_to_initial();
      None
    }
  }

  pub fn invalidate(&mut self) {
    if !matches!(self.is_single, SingleLocalClass::AtKeyword) {
      self.is_single = SingleLocalClass::Invalid;
      self.local_classes.clear();
    }
  }

  pub fn find_local_class(&mut self, start: Pos, end: Pos) {
    match self.is_single {
      SingleLocalClass::Initial => {
        self.is_single = SingleLocalClass::Single(Range::new(start, end))
      }
      SingleLocalClass::Single(_) => {
        self.is_single = SingleLocalClass::Invalid;
        self.local_classes.clear();
      }
      _ => {}
    };
  }

  pub fn find_at_keyword(&mut self) {
    self.is_single = SingleLocalClass::AtKeyword;
    self.local_classes.clear();
  }

  pub fn reset_to_initial(&mut self) {
    self.is_single = SingleLocalClass::Initial;
    self.local_classes.clear();
  }

  pub fn find_comma(&mut self, lexer: &Lexer<'s>) -> Option<()> {
    if let SingleLocalClass::Single(range) = &self.is_single {
      self
        .local_classes
        .push(lexer.slice(range.start, range.end)?);
      self.is_single = SingleLocalClass::Initial
    } else {
      self.is_single = SingleLocalClass::Invalid;
    }
    Some(())
  }
}

#[derive(Debug, Default, Clone)]
enum SingleLocalClass {
  #[default]
  Initial,
  Single(Range),
  AtKeyword,
  Invalid,
}

#[derive(Debug)]
struct InProperty<T: ReservedValues> {
  reserved: T,
  rename: Option<Range>,
}

impl<T: ReservedValues> InProperty<T> {
  pub fn new(reserved: T) -> Self {
    Self {
      reserved,
      rename: None,
    }
  }

  fn check_reserved(&mut self, ident: &str, flags: TokenFlags) -> bool {
    self.reserved.check(ident, flags)
  }

  pub fn reset_reserved(&mut self) {
    self.reserved.reset();
  }

  pub fn set_rename(&mut self, ident: &str, flags: TokenFlags, range: Range) {
    if self.check_reserved(ident, flags) {
      self.rename = Some(range);
    }
  }

  pub fn take_rename(&mut self, at_top_level: bool) -> Option<Range> {
    // Don't rename when we in functions
    if !at_top_level {
      return None;
    }
    std::mem::take(&mut self.rename)
  }
}

trait ReservedValues {
  fn check(&mut self, ident: &str, flags: TokenFlags) -> bool;
  fn reset(&mut self);
}

#[derive(Debug, Default)]
struct AnimationReserved {
  bits: u32,
}

impl ReservedValues for AnimationReserved {
  fn check(&mut self, ident: &str, flags: TokenFlags) -> bool {
    let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
    let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
      return true;
    };
    if is_css_wide_keyword(ident) {
      return false;
    }
    match ident {
      "normal" => self.check_and_update(Self::NORMAL),
      "reverse" => self.check_and_update(Self::REVERSE),
      "alternate" => self.check_and_update(Self::ALTERNATE),
      "alternate-reverse" => self.check_and_update(Self::ALTERNATE_REVERSE),
      "forwards" => self.check_and_update(Self::FORWARDS),
      "backwards" => self.check_and_update(Self::BACKWARDS),
      "both" => self.check_and_update(Self::BOTH),
      "infinite" => self.check_and_update(Self::INFINITE),
      "paused" => self.check_and_update(Self::PAUSED),
      "running" => self.check_and_update(Self::RUNNING),
      "ease" => self.check_and_update(Self::EASE),
      "ease-in" => self.check_and_update(Self::EASE_IN),
      "ease-out" => self.check_and_update(Self::EASE_OUT),
      "ease-in-out" => self.check_and_update(Self::EASE_IN_OUT),
      "linear" => self.check_and_update(Self::LINEAR),
      "step-end" => self.check_and_update(Self::STEP_END),
      "step-start" => self.check_and_update(Self::STEP_START),
      // keywords values
      "none" => false,
      _ => true,
    }
  }

  fn reset(&mut self) {
    self.bits = 0;
  }
}

impl AnimationReserved {
  const NORMAL: u32 = 1 << 0;
  const REVERSE: u32 = 1 << 1;
  const ALTERNATE: u32 = 1 << 2;
  const ALTERNATE_REVERSE: u32 = 1 << 3;
  const FORWARDS: u32 = 1 << 4;
  const BACKWARDS: u32 = 1 << 5;
  const BOTH: u32 = 1 << 6;
  const INFINITE: u32 = 1 << 7;
  const PAUSED: u32 = 1 << 8;
  const RUNNING: u32 = 1 << 9;
  const EASE: u32 = 1 << 10;
  const EASE_IN: u32 = 1 << 11;
  const EASE_OUT: u32 = 1 << 12;
  const EASE_IN_OUT: u32 = 1 << 13;
  const LINEAR: u32 = 1 << 14;
  const STEP_END: u32 = 1 << 15;
  const STEP_START: u32 = 1 << 16;

  fn check_and_update(&mut self, bit: u32) -> bool {
    if self.bits & bit == bit {
      return true;
    }
    self.bits |= bit;
    false
  }
}

#[inline]
fn normalize_keyword<'a>(
  ident: &str,
  flags: TokenFlags,
  buf: &'a mut [u8; MAX_CSS_KEYWORD_LEN],
) -> Option<&'a str> {
  if flags.has_escape() {
    decode_css_keyword(ident, buf)
  } else {
    lowercase_ascii_keyword(ident, buf)
  }
}

#[inline]
fn is_css_wide_keyword(ident: &str) -> bool {
  matches!(
    ident,
    "initial" | "inherit" | "unset" | "revert" | "revert-layer"
  )
}

#[derive(Debug, Default)]
struct ListStyleReserved {
  position_available: bool,
}

impl ReservedValues for ListStyleReserved {
  fn check(&mut self, ident: &str, flags: TokenFlags) -> bool {
    let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
    let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
      return true;
    };
    if is_css_wide_keyword(ident) {
      return false;
    }
    match ident {
      // https://www.w3.org/TR/css-counter-styles-3/#simple-numeric
      "decimal"
      | "decimal-leading-zero"
      | "arabic-indic"
      | "armenian"
      | "upper-armenian"
      | "lower-armenian"
      | "bengali"
      | "cambodian"
      | "khmer"
      | "cjk-decimal"
      | "devanagari"
      | "georgian"
      | "gujarati"
      | "gurmukhi"
      | "hebrew"
      | "kannada"
      | "lao"
      | "malayalam"
      | "mongolian"
      | "myanmar"
      | "oriya"
      | "persian"
      | "lower-roman"
      | "upper-roman"
      | "tamil"
      | "telugu"
      | "thai"
      | "tibetan"
      // https://www.w3.org/TR/css-counter-styles-3/#simple-alphabetic
      | "lower-alpha"
      | "lower-latin"
      | "upper-alpha"
      | "upper-latin"
      | "lower-greek"
      | "hiragana"
      | "hiragana-iroha"
      | "katakana"
      | "katakana-iroha"
      // https://www.w3.org/TR/css-counter-styles-3/#simple-symbolic
      | "disc"
      | "circle"
      | "square"
      | "disclosure-open"
      | "disclosure-closed"
      // https://www.w3.org/TR/css-counter-styles-3/#simple-fixed
      | "cjk-earthly-branch"
      | "cjk-heavenly-stem"
      // https://www.w3.org/TR/css-counter-styles-3/#complex-cjk
      | "japanese-informal"
      | "japanese-formal"
      | "korean-hangul-formal"
      | "korean-hanja-informal"
      | "korean-hanja-formal"
      | "simp-chinese-informal"
      | "simp-chinese-formal"
      | "trad-chinese-informal"
      | "trad-chinese-formal"
      | "ethiopic-numeric"
      // keywords values
      | "none" => false,
      // The first position keyword in the shorthand fills the position
      // slot. A later one can be a custom counter style name.
      "inside" | "outside" => !std::mem::take(&mut self.position_available),
      _ => true,
    }
  }

  fn reset(&mut self) {}
}

#[derive(Debug, Default)]
struct FontPaletteReserved;

impl ReservedValues for FontPaletteReserved {
  fn check(&mut self, ident: &str, _flags: TokenFlags) -> bool {
    ident.starts_with("--")
  }

  fn reset(&mut self) {}
}

fn is_reserved_container_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  is_css_wide_keyword(ident)
    || matches!(
      ident,
      "normal" | "size" | "inline-size" | "scroll-state" | "none"
    )
}

fn is_reserved_grid_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  is_css_wide_keyword(ident)
    || matches!(
      ident,
      "auto"
        | "span"
        | "auto-flow"
        | "dense"
        | "row"
        | "column"
        | "none"
        | "subgrid"
        | "masonry"
        | "max-content"
        | "min-content"
    )
}

/// Decide whether a raw-scanned ident inside a special property value must be
/// handed back to the regular tokenizer. The check applies to plain idents and
/// function names alike: `url`/`var`/`image-set` and `--`-prefixed functions
/// are stopped by the caller's generic dependency-function rule, while any
/// other non-reserved function name also stops the scan so the tokenizer can
/// push it onto the balanced stack. `icss_symbols` is only consulted for the
/// property kinds whose values can reference ICSS symbols.
pub(crate) fn special_value_is_candidate(
  property: PropertyKind,
  ident: &str,
  icss_symbols: Option<&FxHashSet<&str>>,
) -> bool {
  if icss_symbols.is_some_and(|symbols| symbols.contains(ident)) {
    return true;
  }
  match property {
    PropertyKind::ListStyle | PropertyKind::ListStyleType => {
      // Keep position keywords so the shorthand parser can track their order.
      ListStyleReserved::default().check(ident, TokenFlags::ascii())
    }
    PropertyKind::FontPalette => ident.starts_with("--"),
    PropertyKind::Container => !is_reserved_container_ident(ident, TokenFlags::ascii()),
    PropertyKind::GridGeneric
    | PropertyKind::GridTemplateLike
    | PropertyKind::GridTemplateAreas => !is_reserved_grid_ident(ident, TokenFlags::ascii()),
    PropertyKind::Animation
    | PropertyKind::ViewTransitionName
    | PropertyKind::ViewTransitionGroup
    | PropertyKind::ViewTransitionClass
    | PropertyKind::Generic
    | PropertyKind::Composes
    | PropertyKind::CustomProperty => false,
  }
}

fn is_reserved_view_transition_ident(
  kind: ViewTransitionProperty,
  ident: &str,
  flags: TokenFlags,
) -> bool {
  let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut normalized) else {
    return false;
  };
  if is_css_wide_keyword(ident) {
    return true;
  }
  match ident {
    "none" => matches!(
      kind,
      ViewTransitionProperty::Name | ViewTransitionProperty::Class
    ),
    "auto" | "match-element" => kind == ViewTransitionProperty::Name,
    "normal" | "contain" | "nearest" => kind == ViewTransitionProperty::Group,
    _ => false,
  }
}

fn is_reserved_container_query_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  matches!(ident, "none" | "and" | "or" | "not")
}

fn parse_grid_template_area_ranges(input: &str, offset: Pos) -> impl Iterator<Item = Range> + '_ {
  let bytes = input.as_bytes();
  let mut i = 0usize;

  std::iter::from_fn(move || {
    loop {
      while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
      }
      let start = i;
      while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
        i += 1;
      }
      if start == i {
        return None;
      }
      if !input[start..i].bytes().all(|c| c == b'.') {
        return Some(Range::new(offset + start as Pos, offset + i as Pos));
      }
    }
  })
}

#[derive(Debug)]
struct BlockItemCheckpoint<'s> {
  dependencies: [usize; 4],
  balanced: usize,
  mode: Option<ModeCheckpoint<'s>>,
}

/// Mode state restored separately from the balanced stack's nesting counters.
#[derive(Debug)]
struct ModeCheckpoint<'s> {
  current: Mode,
  resulting_global: Option<Pos>,
  pure_ignore_pending: bool,
  pure_selector: PureSelectorState,
  composes: Option<ComposesLocalClasses<'s>>,
}

/// Warnings are external effects too. Hold them only while both grammars live.
#[derive(Debug)]
struct WarningHandler<'s, W> {
  inner: W,
  deferred: bool,
  pending: SmallVec<[Warning<'s>; 2]>,
}

impl<'s, W: HandleWarning<'s>> HandleWarning<'s> for WarningHandler<'s, W> {
  fn handle_warning(&mut self, warning: Warning<'s>) {
    if self.deferred {
      self.pending.push(warning);
    } else {
      self.inner.handle_warning(warning);
    }
  }
}

impl<'s, W: HandleWarning<'s>> WarningHandler<'s, W> {
  fn finish(&mut self, commit: bool) {
    self.deferred = false;
    if commit {
      for warning in self.pending.drain(..) {
        self.inner.handle_warning(warning);
      }
    } else {
      self.pending.clear();
    }
  }
}

#[derive(Debug, Default)]
struct DeclarationState {
  kind: PropertyKind,
  important_pending: bool,
  phase: DeclarationPhase,
}

#[derive(Debug, Default)]
enum DeclarationPhase {
  #[default]
  None,
  PendingCustomProperty(Range),
  Animation(InProperty<AnimationReserved>),
  ListStyle(InProperty<ListStyleReserved>),
  FontPalette(InProperty<FontPaletteReserved>),
}

impl DeclarationState {
  #[inline]
  fn reset(&mut self) {
    *self = Self::default();
  }

  #[inline]
  fn has_animation(&self) -> bool {
    matches!(self.phase, DeclarationPhase::Animation(_))
  }

  #[inline]
  fn has_list_style(&self) -> bool {
    matches!(self.phase, DeclarationPhase::ListStyle(_))
  }

  #[inline]
  fn has_font_palette(&self) -> bool {
    matches!(self.phase, DeclarationPhase::FontPalette(_))
  }

  #[inline]
  fn animation_mut(&mut self) -> Option<&mut InProperty<AnimationReserved>> {
    match &mut self.phase {
      DeclarationPhase::Animation(state) => Some(state),
      _ => None,
    }
  }

  #[inline]
  fn list_style_mut(&mut self) -> Option<&mut InProperty<ListStyleReserved>> {
    match &mut self.phase {
      DeclarationPhase::ListStyle(state) => Some(state),
      _ => None,
    }
  }

  #[inline]
  fn font_palette_mut(&mut self) -> Option<&mut InProperty<FontPaletteReserved>> {
    match &mut self.phase {
      DeclarationPhase::FontPalette(state) => Some(state),
      _ => None,
    }
  }

  #[inline]
  fn take_pending_custom_property(&mut self) -> Option<Range> {
    let DeclarationPhase::PendingCustomProperty(range) = self.phase else {
      return None;
    };
    self.phase = DeclarationPhase::None;
    Some(range)
  }
}

#[derive(Debug)]
struct IcssSymbolTable<'s> {
  symbols: FxHashSet<&'s str>,
  filter: [u64; 16],
  min_len: usize,
  max_len: usize,
}

impl Default for IcssSymbolTable<'_> {
  fn default() -> Self {
    Self {
      symbols: Default::default(),
      filter: [0; 16],
      min_len: usize::MAX,
      max_len: 0,
    }
  }
}

impl<'s> IcssSymbolTable<'s> {
  #[inline]
  fn is_empty(&self) -> bool {
    self.symbols.is_empty()
  }

  #[inline]
  fn as_set(&self) -> Option<&FxHashSet<&'s str>> {
    (!self.symbols.is_empty()).then_some(&self.symbols)
  }

  #[inline]
  fn filter_bit(value: &str) -> (usize, u64) {
    let bytes = value.as_bytes();
    let len = bytes.len();
    let first = bytes.first().copied().unwrap_or_default() as usize;
    let middle = bytes.get(len / 2).copied().unwrap_or_default() as usize;
    let last = bytes.last().copied().unwrap_or_default() as usize;
    let mut hash = len.wrapping_mul(0x9e37_79b1);
    hash ^= first.wrapping_mul(0x85eb_ca6b);
    hash ^= middle.wrapping_mul(0xc2b2_ae35);
    hash ^= last.wrapping_mul(0x27d4_eb2f);
    hash ^= hash >> 16;
    let bit = hash & 1023;
    (bit >> 6, 1u64 << (bit & 63))
  }

  #[inline]
  fn contains(&self, value: &str) -> bool {
    let len = value.len();
    if len < self.min_len || len > self.max_len {
      return false;
    }
    let (word, bit) = Self::filter_bit(value);
    self.filter[word] & bit != 0 && self.symbols.contains(value)
  }

  fn insert(&mut self, value: &'s str) {
    let len = value.len();
    self.min_len = self.min_len.min(len);
    self.max_len = self.max_len.max(len);
    let (word, bit) = Self::filter_bit(value);
    self.filter[word] |= bit;
    self.symbols.insert(value);
  }
}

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
          let custom =
            dashed_ident_name_start(stream.slice_trusted(first.range.start, first.range.end))
              .is_some();
          let property_local = self
            .mode_data
            .as_ref()
            .is_some_and(ModeData::is_property_local_mode);
          let property = Self::classify_property(
            stream.slice_trusted(first.range.start, first.range.end),
            first.flags,
            has_mode,
            property_local,
          );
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
      // The `!important` suffix isn't an animation or view-transition name candidate.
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
          if matches!(
            self.scan_context,
            ScanContext::SpecialValue(
              PropertyKind::Animation
                | PropertyKind::ViewTransitionName
                | PropertyKind::ViewTransitionGroup
                | PropertyKind::ViewTransitionClass
            )
          ) && self.balanced.is_empty()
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
          let mut class_end = token.range.end;
          let mut consumes_name = false;
          if stream.lexer().could_start_ident_at(token.range.end) {
            let next = stream.peek(keep_comments);
            if next.token.kind == TokenKind::Ident && next.token.range.start == token.range.end {
              class_end = next.token.range.end;
              consumes_name = true;
            }
          }
          result = self.handle_class_or_id(
            stream.lexer_mut(),
            SelectorIdentKind::Class,
            token.range.start,
            class_end,
          );
          if consumes_name {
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
        TokenKind::Colon if stream.lexer().could_start_ident_at(token.range.end) => {
          let next = stream.peek(keep_comments);
          if matches!(next.token.kind, TokenKind::Ident | TokenKind::Function)
            && next.token.range.start == token.range.end
          {
            let (end, function) = (next.token.range.end, next.token.kind == TokenKind::Function);
            stream.next(keep_comments);
            result = if function {
              self.handle_pseudo_function(stream, token.range.start, end)
            } else {
              self.handle_pseudo_class(stream, token.range.start, end)
            };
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
  fn fast_forward_generic_value(&self, stream: &mut TokenStream<'_, 's>, keep_comments: bool) {
    let preserve_strings = self
      .balanced
      .last()
      .is_some_and(|last| last.kind.is_url_like());
    let preserve_delimiters = !self.balanced.is_empty();
    if self.icss_symbols.is_empty() && !keep_comments {
      stream.fast_forward_generic_value_without_candidates_if_buffer_empty(
        preserve_strings,
        preserve_delimiters,
      );
    } else {
      stream.fast_forward_generic_value_if_buffer_empty(
        keep_comments,
        preserve_strings,
        preserve_delimiters,
        self.icss_symbol_predicate(),
        is_css_modules_pure_magic_comment,
      );
    }
  }

  #[inline]
  fn fast_forward_at_rule(&self, stream: &mut TokenStream<'_, 's>, keep_comments: bool) {
    let preserve_strings = self
      .balanced
      .last()
      .is_some_and(|last| last.kind.is_url_like());
    let preserve_delimiters = !self.balanced.is_empty();
    stream.fast_forward_at_rule_if_buffer_empty(
      keep_comments,
      preserve_strings,
      preserve_delimiters,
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
    // View-transition names also need to preserve the `!important` delimiter.
    if property == PropertyKind::Animation || property.is_view_transition() {
      return;
    }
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

  fn enter_property_value(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    match self.declaration.kind {
      PropertyKind::Animation => {
        self.declaration.phase =
          DeclarationPhase::Animation(InProperty::new(AnimationReserved::default()));
      }
      PropertyKind::ListStyle | PropertyKind::ListStyleType => {
        self.declaration.phase = DeclarationPhase::ListStyle(InProperty::new(ListStyleReserved {
          position_available: self.declaration.kind == PropertyKind::ListStyle,
        }));
      }
      PropertyKind::FontPalette => {
        self.declaration.phase =
          DeclarationPhase::FontPalette(InProperty::new(FontPaletteReserved));
      }
      PropertyKind::CustomProperty => {
        if self
          .mode_data
          .as_ref()
          .is_some_and(ModeData::is_property_local_mode)
          && let Some(range) = self.declaration.take_pending_custom_property()
        {
          let name = dashed_ident_name(stream.lexer().slice(range.start, range.end)?)?;
          self.push_local_ident_decl(LocalIdentKind::Var, name, range);
        }
        self.declaration.phase = DeclarationPhase::None;
      }
      PropertyKind::Container
      | PropertyKind::GridGeneric
      | PropertyKind::GridTemplateLike
      | PropertyKind::GridTemplateAreas
      | PropertyKind::Generic
      | PropertyKind::Composes
      | PropertyKind::ViewTransitionName
      | PropertyKind::ViewTransitionGroup
      | PropertyKind::ViewTransitionClass => {
        self.declaration.phase = DeclarationPhase::None;
      }
    }
    self.set_scan_context(stream, ScanContext::for_property(self.declaration.kind));
    Some(())
  }

  fn classify_property(
    name: &str,
    flags: TokenFlags,
    has_mode: bool,
    property_local_mode: bool,
  ) -> PropertyKind {
    if dashed_ident_name_start(name).is_some() {
      return if property_local_mode {
        PropertyKind::CustomProperty
      } else {
        PropertyKind::Generic
      };
    }
    let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
    let Some(name) = normalize_keyword(name, flags, &mut normalized) else {
      return PropertyKind::Generic;
    };
    if matches!(name, "composes" | "compose-with") {
      return PropertyKind::Composes;
    }
    if has_mode {
      match name {
        "view-transition-name" => return PropertyKind::ViewTransitionName,
        "view-transition-group" => return PropertyKind::ViewTransitionGroup,
        "view-transition-class" => return PropertyKind::ViewTransitionClass,
        _ => {}
      }
    }
    if !property_local_mode {
      return PropertyKind::Generic;
    }
    let unprefixed = strip_vendor_prefix(name).unwrap_or(name);
    if matches!(unprefixed, "animation" | "animation-name") {
      return PropertyKind::Animation;
    }
    match name {
      "list-style" => PropertyKind::ListStyle,
      "list-style-type" => PropertyKind::ListStyleType,
      "font-palette" => PropertyKind::FontPalette,
      "container" | "container-name" => PropertyKind::Container,
      "grid" | "grid-area" | "grid-column" | "grid-column-end" | "grid-column-start"
      | "grid-row" | "grid-row-end" | "grid-row-start" => PropertyKind::GridGeneric,
      "grid-template" | "grid-template-columns" | "grid-template-rows" => {
        PropertyKind::GridTemplateLike
      }
      "grid-template-areas" => PropertyKind::GridTemplateAreas,
      _ => PropertyKind::Generic,
    }
  }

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

  fn get_media(&self, lexer: &Lexer<'s>, start: Pos, end: Pos) -> Option<&'s str> {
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

  fn lex_charset_at_rule(&mut self, stream: &mut TokenStream<'_, 's>, start: Pos) -> Option<()> {
    let string = stream.next_parser_token().token;
    if string.kind != TokenKind::QuotedString {
      return Some(());
    }

    let next = stream.next_parser_token().token;
    if next.kind == TokenKind::Semicolon {
      self
        .dependency_context
        .push_dependency(Dependency::Charset {
          value: stream.slice(string.value_range.start, string.value_range.end)?,
          range: Range::new(start, next.range.end),
        });
    }
    Some(())
  }

  fn lex_icss_import(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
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

  fn lex_value_at_rule(&mut self, stream: &mut TokenStream<'_, 's>, start: Pos) -> Option<()> {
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

  fn lex_icss_export(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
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

  fn lex_local_var(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let name_token = stream.next_parser_token().token;
    let start = name_token.range.start;
    let raw_name = stream.slice(start, name_token.range.end)?;
    let name = if name_token.kind == TokenKind::Ident {
      dashed_ident_name(raw_name)
    } else {
      None
    };
    let Some(name) = name else {
      self.handle_warning.handle_warning(Warning {
        kind: WarningKind::Unexpected {
          message: "Expected starts with '--' during parsing of 'var()'",
        },
        range: Range::new(start, (start + 2).min(name_token.range.end)),
      });
      return Some(());
    };
    let end = name_token.range.end;
    let next = stream.peek_significant_skipping_comments(true).token;
    let (from, from_is_global) = if next.kind == TokenKind::Ident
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
        path_token.kind == TokenKind::Ident && path == "global",
      )
    } else {
      (None, false)
    };
    self
      .dependency_context
      .push_dependency(Dependency::LocalVar {
        name,
        range: Range::new(start, end),
        from,
        from_is_global,
      });
    Some(())
  }

  fn dashed_at_rule_spec(kind: AtRuleKind) -> Option<DashedAtRuleSpec> {
    match kind {
      AtRuleKind::Property => Some(DashedAtRuleSpec {
        kind: LocalIdentKind::Var,
        dashed_message: "Expected starts with '--' during parsing of '@property'",
        open_brace_message: "Expected '{' during parsing of '@property'",
      }),
      AtRuleKind::FontPaletteValues => Some(DashedAtRuleSpec {
        kind: LocalIdentKind::FontPalette,
        dashed_message: "Expected starts with '--' during parsing of '@font-palette-values'",
        open_brace_message: "Expected '{' during parsing of '@font-palette-values'",
      }),
      _ => None,
    }
  }

  fn enter_at_rule_mode_wrapper(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    pure_global_message: &'static str,
    expected_pseudo_message: &'static str,
  ) -> Option<Option<(Token, bool)>> {
    let first = stream.next_parser_token().token;
    if first.kind != TokenKind::Colon {
      return Some(Some((first, false)));
    }
    let pseudo_start = first.range.start;
    let pseudo_name = stream.next_parser_token().token;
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
      return Some(None);
    }
    Some(Some((stream.next_parser_token().token, is_function)))
  }

  fn exit_at_rule_mode_wrapper(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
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
    let mode_data = self
      .mode_data
      .as_mut()
      .expect("CSS Modules mode data must exist while leaving an at-rule mode function");
    mode_data.inside_mode_function -= 1;
    self.balanced.pop_without_moda_data();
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
    let name_token = stream.next_parser_token().token;
    let start = name_token.range.start;
    if name_token.kind != TokenKind::Ident
      || !stream.slice(start, name_token.range.end)?.starts_with("--")
    {
      self.warn_unexpected(
        Range::new(start, (start + 2).min(name_token.range.end)),
        spec.dashed_message,
      );
      return Some(());
    }
    let end = name_token.range.end;
    let name = dashed_ident_name(stream.slice(start, end)?)?;
    self.push_local_ident_decl(spec.kind, name, Range::new(start, end));
    self.expect_at_rule_open_brace(stream, spec.open_brace_message);
    Some(())
  }

  fn lex_local_keyframes_decl(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let Some((name_token, is_function)) = self.enter_at_rule_mode_wrapper(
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
        "Expected ')' during parsing of '@keyframes :local(' or '@keyframes :global('",
      )
    {
      return Some(());
    }
    self.expect_at_rule_open_brace(stream, "Expected '{' during parsing of '@keyframes'");
    Some(())
  }

  fn handle_local_keyframes_dependency(&mut self, lexer: &Lexer<'s>) -> Option<()> {
    let at_top_level = self.balanced.is_empty();
    let rename = {
      let animation = self
        .declaration
        .animation_mut()
        .expect("animation state must exist while handling an animation dependency");
      let rename = animation.take_rename(at_top_level);
      animation.reset_reserved();
      rename
    };
    if let Some(range) = rename {
      let name = lexer.slice(range.start, range.end)?;
      self.push_local_ident(LocalIdentKind::Keyframes, name, range);
    }
    Some(())
  }

  fn lex_local_counter_style_decl(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
    let name_token = stream.next_parser_token().token;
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
    let name_token = stream.next_parser_token().token;
    if name_token.kind == TokenKind::LeftParenthesis {
      return Some(());
    }
    if name_token.kind != TokenKind::Ident {
      return Some(());
    }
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
    let Some((name_token, is_function)) = self.enter_at_rule_mode_wrapper(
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
    {
      let name = dashed_ident_name(stream.slice(start, end)?)?;
      self.push_local_ident_decl(LocalIdentKind::Function, name, Range::new(start, end));
    }

    if is_function
      && !self.exit_at_rule_mode_wrapper(
        stream,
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

  fn handle_local_counter_style_dependency(&mut self, lexer: &Lexer<'s>) -> Option<()> {
    let at_top_level = self.balanced.is_empty();
    let list_style = self
      .declaration
      .list_style_mut()
      .expect("list-style state must exist while handling a counter-style dependency");
    if let Some(range) = list_style.take_rename(at_top_level) {
      let name = lexer.slice(range.start, range.end)?;
      self.push_local_ident(LocalIdentKind::CounterStyle, name, range);
    }
    Some(())
  }

  fn handle_local_font_palette_dependency(&mut self, lexer: &Lexer<'s>) -> Option<()> {
    let at_top_level = self.balanced.is_empty();
    let font_palette = self
      .declaration
      .font_palette_mut()
      .expect("font-palette state must exist while handling a font-palette dependency");
    if let Some(range) = font_palette.take_rename(at_top_level) {
      let name = dashed_ident_name(lexer.slice(range.start, range.end)?)?;
      self.push_local_ident(LocalIdentKind::FontPalette, name, range);
    }
    Some(())
  }

  fn lex_composes(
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

      let item_start = first.range.start;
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

        if delimiter.kind == TokenKind::Function
          && stream.slice(delimiter.range.start, delimiter.range.end)? == "global("
        {
          let global_start = delimiter.range.start;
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
          item_end = right_parenthesis.range.end;
          self.dependency_context.push_composes(
            local_classes.iter().copied(),
            std::iter::once(stream.slice(name_range.start, name_range.end)?),
            Some("global"),
            true,
            Range::new(global_start, item_end),
          );
          delimiter = stream.peek_significant_skipping_comments(true).token;
          continue;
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

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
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

  fn handle_url(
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

  fn handle_string(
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
        if let Some(mode_data) = &self.mode_data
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

  fn handle_at_keyword(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
    flags: TokenFlags,
  ) -> Option<()> {
    let name = stream.slice_trusted(start, end);
    let kind = Self::classify_at_rule(name, flags);
    self.set_scan_context(stream, ScanContext::AtRule(kind));
    if kind == AtRuleKind::Namespace {
      self.scope = Scope::AtNamespaceInvalid;
      self.handle_warning.handle_warning(Warning {
        range: Range::new(start, end),
        kind: WarningKind::NamespaceNotSupportedInBundledCss,
      });
    } else if kind == AtRuleKind::Import {
      if !self.allow_import_at_rule {
        self.scope = Scope::AtImportInvalid;
        self.handle_warning.handle_warning(Warning {
          range: Range::new(start, end),
          kind: WarningKind::NotPrecededAtImport,
        });
        return Some(());
      }
      self.scope = Scope::InAtImport(ImportData::new(start));
    } else if kind == AtRuleKind::Charset {
      self.lex_charset_at_rule(stream, start)?;
      self.set_scan_context(stream, ScanContext::TopLevel);
      self.is_next_rule_prelude = true;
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

  fn finish_property_value(&mut self, lexer: &mut Lexer<'s>, end: Pos) -> Option<()> {
    if let Some(mode_data) = &mut self.mode_data {
      mode_data.pure_selector = PureSelectorState::Global(end);
      if mode_data.is_property_local_mode() {
        if self.declaration.has_animation() {
          self.handle_local_keyframes_dependency(lexer)?;
        }
        if self.declaration.has_list_style() {
          self.handle_local_counter_style_dependency(lexer)?;
        }
        if self.declaration.has_font_palette() {
          self.handle_local_font_palette_dependency(lexer)?;
        }
      }
    }
    self.declaration.reset();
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

  fn handle_semicolon(&mut self, lexer: &mut Lexer<'s>, start: Pos, end: Pos) -> Option<()> {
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

  fn handle_function(
    &mut self,
    stream: &mut TokenStream<'_, 's>,
    start: Pos,
    end: Pos,
  ) -> Option<()> {
    let name = stream.slice_trusted(start, end);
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
    let at_import_top_level =
      matches!(self.scope, Scope::InAtImport(_)) && self.balanced.is_empty();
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

    let Some(mode_data) = &self.mode_data else {
      return Some(());
    };
    if mode_data.is_current_local_mode() && name.starts_with("--") && end > start + 1 {
      let ident_name = dashed_ident_name(stream.slice(start, end - 1)?)?;
      self.push_local_ident(
        LocalIdentKind::Function,
        ident_name,
        Range::new(start, end - 1),
      );
    }
    if self
      .mode_data
      .as_ref()
      .is_some_and(ModeData::is_current_local_mode)
      && function == FunctionKind::Var
    {
      self.lex_local_var(stream)?;
    }
    Some(())
  }

  fn handle_left_parenthesis(&mut self, _: &mut Lexer<'s>, start: Pos, end: Pos) -> Option<()> {
    self
      .balanced
      .push(BalancedItem::new_other(start, end), self.mode_data.as_mut());
    Some(())
  }

  fn handle_right_parenthesis(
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

  fn handle_ident(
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
          let name = dashed_ident_name(stream.slice(start, end)?)?;
          self.push_local_ident(LocalIdentKind::Function, name, Range::new(start, end));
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
            (DeclarationPhase::FontPalette(font_palette), _) => {
              // Not inside functions or inside palette-mix()
              if self.balanced.is_empty()
                || matches!(
                  self.balanced.last(),
                  Some(last) if matches!(last.kind, BalancedItemKind::Function(FunctionKind::PaletteMix))
                )
              {
                font_palette.set_rename(stream.slice(start, end)?, flags, Range::new(start, end));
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
            _ => {}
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

  #[inline]
  fn in_view_transition_selector(&self) -> bool {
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

  fn handle_class_or_id(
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

  fn handle_left_curly_bracket(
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
        self.scope = Scope::InBlock;
        if self.mode_data.is_none()
          || matches!(&self.mode_data, Some(mode_data) if !matches!(mode_data.composes_local_classes.is_single, SingleLocalClass::AtKeyword))
        {
          self.block_nesting_level = 1;
        }
      }
      Scope::InBlock => {
        let is_at_rule_block = matches!(
            &self.mode_data,
            Some(mode_data)
                if matches!(mode_data.composes_local_classes.is_single, SingleLocalClass::AtKeyword)
        );
        if !is_at_rule_block {
          self.block_nesting_level += 1;
        }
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

  fn handle_right_curly_bracket(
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
    if matches!(self.scope, Scope::InBlock) {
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

  fn handle_pseudo_function(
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

  fn handle_pseudo_class(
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

  fn handle_comma(&mut self, lexer: &mut Lexer<'s>, start: Pos, end: Pos) -> Option<()> {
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
