use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use super::{
  at_rules::ImportData,
  properties::{AnimationReserved, InProperty, ListStyleReserved, PropertyKind},
};
use crate::{
  HandleWarning, Lexer, Pos,
  dependency_types::{Mode, Range, Warning},
  lexer::FunctionKind,
};

#[derive(Debug)]
pub(super) enum Scope<'s> {
  TopLevel,
  InBlock,
  InAtImport(ImportData<'s>),
  AtImportInvalid,
  AtNamespaceInvalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanContext {
  TopLevel,
  BlockItem,
  Selector,
  ScopePrelude,
  DeclarationName,
  GenericValue,
  SpecialValue(PropertyKind),
  AtRule(AtRuleKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectorIdentKind {
  Class,
  Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AtRuleKind {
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
  ViewTransition,
  PositionTry,
  ColorProfile,
  Scope,
  Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AtRuleBlockKind {
  Other,
  CounterStyle,
  ViewTransition,
}

impl ScanContext {
  pub(super) fn scans_selectors(self) -> bool {
    matches!(self, Self::Selector | Self::ScopePrelude)
  }

  pub(super) fn for_property(property: PropertyKind) -> Self {
    if property == PropertyKind::Generic {
      Self::GenericValue
    } else {
      Self::SpecialValue(property)
    }
  }
}

const _: () = assert!(std::mem::size_of::<ScanContext>() == 2);

#[derive(Debug, Default)]
pub(super) struct BalancedStack(pub(super) SmallVec<[BalancedItem; 3]>);

impl BalancedStack {
  #[inline]
  pub(super) fn len(&self) -> usize {
    self.0.len()
  }

  #[inline]
  pub(super) fn last(&self) -> Option<&BalancedItem> {
    self.0.last()
  }

  #[inline]
  pub(super) fn last_mut(&mut self) -> Option<&mut BalancedItem> {
    self.0.last_mut()
  }

  #[inline]
  pub(super) fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  pub(super) fn last_component(&self) -> Option<&BalancedItem> {
    self.0.iter().rev().find(|item| !item.kind.is_mode_class())
  }

  #[inline]
  pub(super) fn push(&mut self, item: BalancedItem, mode_data: Option<&mut ModeData>) {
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
  pub(super) fn pop(&mut self, mode_data: Option<&mut ModeData>) -> Option<BalancedItem> {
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
  pub(super) fn pop_without_moda_data(&mut self) -> Option<BalancedItem> {
    self.0.pop()
  }

  pub(super) fn pop_mode_pseudo_class(&mut self, mode_data: &mut ModeData) {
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

  pub(super) fn update_current_mode(&self, mode_data: &mut ModeData) {
    mode_data.set_current_mode(self.topmost_mode(mode_data));
  }

  pub(super) fn update_property_mode(&self, mode_data: &mut ModeData) {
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
pub(super) struct BalancedItem {
  pub(super) kind: BalancedItemKind,
  state: u8,
  pub(super) range: Range,
  pub(super) magic_comments: Option<Range>,
}

impl BalancedItem {
  #[inline]
  pub(super) fn new(kind: BalancedItemKind, start: Pos, end: Pos) -> Self {
    Self {
      kind,
      state: 0,
      range: Range::new(start, end),
      magic_comments: None,
    }
  }

  #[inline]
  pub(super) fn new_mode_class(local: bool, start: Pos, end: Pos) -> Self {
    let kind = if local {
      BalancedItemKind::LocalClass
    } else {
      BalancedItemKind::GlobalClass
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub(super) fn new_function(kind: FunctionKind, start: Pos, end: Pos) -> Self {
    let kind = if kind.tracks_balanced_function() {
      BalancedItemKind::Function(kind)
    } else {
      BalancedItemKind::Other
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub(super) fn new_pseudo_function(kind: FunctionKind, start: Pos, end: Pos) -> Self {
    let kind = match kind {
      FunctionKind::Local => BalancedItemKind::LocalFn,
      FunctionKind::Global => BalancedItemKind::GlobalFn,
      _ => BalancedItemKind::Other,
    };
    Self::new(kind, start, end)
  }

  #[inline]
  pub(super) fn new_square(start: Pos, end: Pos) -> Self {
    Self::new(BalancedItemKind::Square, start, end)
  }

  #[inline]
  pub(super) fn new_curly(start: Pos, end: Pos) -> Self {
    Self::new(BalancedItemKind::Curly, start, end)
  }

  #[inline]
  pub(super) const fn style_seen_colon(&self) -> bool {
    self.state != 0
  }

  #[inline]
  pub(super) fn mark_style_colon(&mut self) {
    self.state = 1;
  }

  #[inline]
  pub(super) const fn mix_after_in(&self) -> bool {
    self.state != 0
  }

  #[inline]
  pub(super) fn set_mix_after_in(&mut self, after_in: bool) {
    self.state = u8::from(after_in);
  }

  #[inline]
  pub(super) const fn arg_index(&self) -> u8 {
    self.state
  }

  #[inline]
  pub(super) fn on_comma(&mut self) {
    match self.kind {
      BalancedItemKind::Function(
        FunctionKind::Counter
        | FunctionKind::Counters
        | FunctionKind::TargetCounter
        | FunctionKind::TargetCounters
        | FunctionKind::Anchor
        | FunctionKind::AnchorSize,
      ) => {
        self.state = self.state.saturating_add(1);
      }
      BalancedItemKind::Function(FunctionKind::ColorMix | FunctionKind::PaletteMix) => {
        self.state = 0;
      }
      _ => {}
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BalancedItemKind {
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
  pub(super) const fn is_mode_local(self) -> bool {
    matches!(self, Self::LocalFn | Self::LocalClass)
  }

  #[inline]
  pub(super) const fn is_mode_global(self) -> bool {
    matches!(self, Self::GlobalFn | Self::GlobalClass)
  }

  #[inline]
  pub(super) const fn is_mode_function(self) -> bool {
    matches!(self, Self::LocalFn | Self::GlobalFn)
  }

  #[inline]
  pub(super) const fn is_mode_class(self) -> bool {
    matches!(self, Self::LocalClass | Self::GlobalClass)
  }

  #[inline]
  pub(super) const fn is_url_like(self) -> bool {
    matches!(
      self,
      Self::Function(FunctionKind::Url | FunctionKind::ImageSet)
    )
  }

  #[inline]
  pub(super) const fn is_semantic_function(self) -> bool {
    matches!(self, Self::Function(function) if function.is_semantic_value_function())
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PureSelectorState {
  Pure,
  Global(Pos),
  ViewTransition(Pos),
}

impl PureSelectorState {
  pub(super) fn global_start(self) -> Option<Pos> {
    match self {
      Self::Pure => None,
      Self::Global(start) | Self::ViewTransition(start) => Some(start),
    }
  }

  pub(super) fn passes_block_purity(self) -> bool {
    !matches!(self, Self::Global(_))
  }
}

#[derive(Debug)]
pub struct ModeData<'s> {
  default: Mode,
  pub(super) current: Mode,
  property: Mode,
  pub(super) resulting_global: Option<Pos>,
  pub(super) pure_selector: PureSelectorState,
  // Count open braces from the outermost local style rule or @keyframes.
  // The nesting level used for composes skips grouping at-rules.
  pub(super) pure_block_depth: u32,
  pure_no_check: bool,
  pub(super) pure_ignore_pending: bool,
  pure_ignored_block_nesting_level: Option<u32>,
  pub(super) composes_local_classes: ComposesLocalClasses<'s>,
  pub(super) inside_mode_function: u32,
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

  pub(super) fn mark_pure_view_transition(&mut self) {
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

  pub(super) fn should_check_selector_purity(&self) -> bool {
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
pub(super) struct ComposesLocalClasses<'s> {
  pub(super) is_single: SingleLocalClass,
  local_classes: SmallVec<[&'s str; 2]>,
}

impl<'s> ComposesLocalClasses<'s> {
  pub(super) fn get_valid_local_classes(
    &mut self,
    lexer: &Lexer<'s>,
  ) -> Option<SmallVec<[&'s str; 2]>> {
    if let SingleLocalClass::Single(range) = &self.is_single {
      let mut local_classes = self.local_classes.clone();
      local_classes.push(lexer.slice(range.start, range.end)?);
      Some(local_classes)
    } else {
      self.reset_to_initial();
      None
    }
  }

  pub(super) fn invalidate(&mut self) {
    if !matches!(self.is_single, SingleLocalClass::AtKeyword) {
      self.is_single = SingleLocalClass::Invalid;
      self.local_classes.clear();
    }
  }

  pub(super) fn find_local_class(&mut self, start: Pos, end: Pos) {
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

  pub(super) fn find_at_keyword(&mut self) {
    self.is_single = SingleLocalClass::AtKeyword;
    self.local_classes.clear();
  }

  pub(super) fn reset_to_initial(&mut self) {
    self.is_single = SingleLocalClass::Initial;
    self.local_classes.clear();
  }

  pub(super) fn find_comma(&mut self, lexer: &Lexer<'s>) -> Option<()> {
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
pub(super) enum SingleLocalClass {
  #[default]
  Initial,
  Single(Range),
  AtKeyword,
  Invalid,
}

#[derive(Debug)]
pub(super) struct BlockItemCheckpoint<'s> {
  pub(super) dependencies: [usize; 4],
  pub(super) balanced: usize,
  pub(super) mode: Option<ModeCheckpoint<'s>>,
}

/// Mode state restored separately from the balanced stack's nesting counters.
#[derive(Debug)]
pub(super) struct ModeCheckpoint<'s> {
  pub(super) current: Mode,
  pub(super) resulting_global: Option<Pos>,
  pub(super) pure_ignore_pending: bool,
  pub(super) pure_selector: PureSelectorState,
  pub(super) composes: Option<ComposesLocalClasses<'s>>,
}

/// Warnings are external effects too. Hold them only while both grammars live.
#[derive(Debug)]
pub(super) struct WarningHandler<'s, W> {
  pub(super) inner: W,
  pub(super) deferred: bool,
  pub(super) pending: SmallVec<[Warning<'s>; 2]>,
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
  pub(super) fn finish(&mut self, commit: bool) {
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
pub(super) struct DeclarationState {
  pub(super) kind: PropertyKind,
  pub(super) important_pending: bool,
  pub(super) phase: DeclarationPhase,
}

#[derive(Debug, Default)]
pub(super) enum DeclarationPhase {
  #[default]
  None,
  PendingCustomProperty(Range),
  Animation(InProperty<AnimationReserved>),
  ListStyle(InProperty<ListStyleReserved>),
  CounterStyleSystem {
    after_extends: bool,
  },
  TimelineTrigger {
    seen_name: bool,
  },
}

impl DeclarationState {
  #[inline]
  pub(super) fn reset(&mut self) {
    *self = Self::default();
  }

  #[inline]
  pub(super) fn has_animation(&self) -> bool {
    matches!(self.phase, DeclarationPhase::Animation(_))
  }

  #[inline]
  pub(super) fn has_list_style(&self) -> bool {
    matches!(self.phase, DeclarationPhase::ListStyle(_))
  }

  #[inline]
  pub(super) fn animation_mut(&mut self) -> Option<&mut InProperty<AnimationReserved>> {
    match &mut self.phase {
      DeclarationPhase::Animation(state) => Some(state),
      _ => None,
    }
  }

  #[inline]
  pub(super) fn list_style_mut(&mut self) -> Option<&mut InProperty<ListStyleReserved>> {
    match &mut self.phase {
      DeclarationPhase::ListStyle(state) => Some(state),
      _ => None,
    }
  }

  #[inline]
  pub(super) fn take_pending_custom_property(&mut self) -> Option<Range> {
    let DeclarationPhase::PendingCustomProperty(range) = self.phase else {
      return None;
    };
    self.phase = DeclarationPhase::None;
    Some(range)
  }
}

#[derive(Debug)]
pub(super) struct IcssSymbolTable<'s> {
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
  pub(super) fn is_empty(&self) -> bool {
    self.symbols.is_empty()
  }

  #[inline]
  pub(super) fn as_set(&self) -> Option<&FxHashSet<&'s str>> {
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
  pub(super) fn contains(&self, value: &str) -> bool {
    let len = value.len();
    if len < self.min_len || len > self.max_len {
      return false;
    }
    let (word, bit) = Self::filter_bit(value);
    self.filter[word] & bit != 0 && self.symbols.contains(value)
  }

  pub(super) fn insert(&mut self, value: &'s str) {
    let len = value.len();
    self.min_len = self.min_len.min(len);
    self.max_len = self.max_len.max(len);
    let (word, bit) = Self::filter_bit(value);
    self.filter[word] |= bit;
    self.symbols.insert(value);
  }
}
