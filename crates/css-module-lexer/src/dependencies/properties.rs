use rustc_hash::FxHashSet;

use super::{
  LexDependencies,
  state::{AtRuleBlockKind, DeclarationPhase, ModeData, PureSelectorState, ScanContext},
};
use crate::{
  HandleWarning, Lexer, Pos,
  css_syntax::{
    MAX_CSS_KEYWORD_LEN, dashed_ident_name, decode_css_keyword, lowercase_ascii_keyword,
    strip_vendor_prefix,
  },
  dependency_types::{LocalIdentKind, Range},
  lexer::{TokenFlags, TokenStream},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PropertyKind {
  #[default]
  Generic,
  Animation,
  ListStyle,
  ListStyleType,
  CounterStyleFallback,
  CounterStyleSystem,
  CounterStyleSpeakAs,
  Counter,
  Container,
  GridGeneric,
  GridTemplateLike,
  GridTemplateAreas,
  ViewTransitionName,
  ViewTransitionGroup,
  ViewTransitionClass,
  ViewTransitionTypes,
  TransitionProperty,
  FontPalette,
  PositionTry,
  AnchorDecl,
  AnchorRef,
  TimelineDecl,
  TimelineRef,
  TriggerDecl,
  TriggerRef,
  TimelineTriggerShorthand,
  Composes,
  CustomProperty,
}

const _: () = assert!(std::mem::size_of::<PropertyKind>() == 1);

impl PropertyKind {
  #[inline]
  pub(super) const fn is_counter_style_descriptor(self) -> bool {
    matches!(
      self,
      Self::CounterStyleFallback | Self::CounterStyleSystem | Self::CounterStyleSpeakAs
    )
  }

  #[inline]
  pub(super) const fn is_grid(self) -> bool {
    matches!(
      self,
      Self::GridGeneric | Self::GridTemplateLike | Self::GridTemplateAreas
    )
  }

  #[inline]
  pub(super) const fn is_view_transition(self) -> bool {
    matches!(
      self,
      Self::ViewTransitionName
        | Self::ViewTransitionGroup
        | Self::ViewTransitionClass
        | Self::ViewTransitionTypes
    )
  }

  #[inline]
  pub(super) const fn view_transition(self) -> Option<ViewTransitionProperty> {
    match self {
      Self::ViewTransitionName => Some(ViewTransitionProperty::Name),
      Self::ViewTransitionGroup => Some(ViewTransitionProperty::Group),
      Self::ViewTransitionClass => Some(ViewTransitionProperty::Class),
      Self::ViewTransitionTypes => Some(ViewTransitionProperty::Types),
      _ => None,
    }
  }

  #[inline]
  pub(super) const fn dashed_ident(self) -> Option<(LocalIdentKind, bool)> {
    match self {
      Self::TransitionProperty => Some((LocalIdentKind::Var, false)),
      Self::FontPalette => Some((LocalIdentKind::FontPalette, false)),
      Self::PositionTry => Some((LocalIdentKind::PositionTry, false)),
      Self::AnchorDecl => Some((LocalIdentKind::Anchor, true)),
      Self::AnchorRef => Some((LocalIdentKind::Anchor, false)),
      Self::TimelineDecl => Some((LocalIdentKind::Timeline, true)),
      Self::TimelineRef => Some((LocalIdentKind::Timeline, false)),
      Self::TriggerDecl => Some((LocalIdentKind::Trigger, true)),
      Self::TriggerRef => Some((LocalIdentKind::Trigger, false)),
      _ => None,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewTransitionProperty {
  Name,
  Group,
  Class,
  Types,
}

#[derive(Debug)]
pub(super) struct InProperty<T: ReservedValues> {
  reserved: T,
  rename: Option<Range>,
}

impl<T: ReservedValues> InProperty<T> {
  pub(super) fn new(reserved: T) -> Self {
    Self {
      reserved,
      rename: None,
    }
  }

  fn check_reserved(&mut self, ident: &str, flags: TokenFlags) -> bool {
    self.reserved.check(ident, flags)
  }

  pub(super) fn reset_reserved(&mut self) {
    self.reserved.reset();
  }

  pub(super) fn set_rename(&mut self, ident: &str, flags: TokenFlags, range: Range) {
    if self.check_reserved(ident, flags) {
      self.rename = Some(range);
    }
  }

  pub(super) fn take_rename(&mut self, at_top_level: bool) -> Option<Range> {
    // Don't rename when we in functions
    if !at_top_level {
      return None;
    }
    std::mem::take(&mut self.rename)
  }
}

pub(super) trait ReservedValues {
  fn check(&mut self, ident: &str, flags: TokenFlags) -> bool;
  fn reset(&mut self);
}

#[derive(Debug, Default)]
pub(super) struct AnimationReserved {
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
pub(super) fn normalize_keyword<'a>(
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
pub(super) fn is_css_wide_keyword(ident: &str) -> bool {
  matches!(
    ident,
    "initial" | "inherit" | "unset" | "revert" | "revert-layer"
  )
}

#[inline]
fn is_reserved_counter_style_keyword(ident: &str) -> bool {
  matches!(
    ident,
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
      | "none"
  )
}

pub(super) fn is_reserved_counter_style_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  is_css_wide_keyword(ident) || is_reserved_counter_style_keyword(ident)
}

pub(super) fn is_reserved_counter_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  is_css_wide_keyword(ident) || matches!(ident, "none" | "list-item" | "page" | "pages")
}

#[derive(Debug, Default)]
pub(super) struct ListStyleReserved {
  pub(super) position_available: bool,
}

impl ReservedValues for ListStyleReserved {
  fn check(&mut self, ident: &str, flags: TokenFlags) -> bool {
    let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
    let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
      return true;
    };
    if is_css_wide_keyword(ident) || is_reserved_counter_style_keyword(ident) {
      return false;
    }
    match ident {
      // The first position keyword in the shorthand fills the position
      // slot. A later one can be a custom counter style name.
      "inside" | "outside" => !std::mem::take(&mut self.position_available),
      _ => true,
    }
  }

  fn reset(&mut self) {}
}

pub(super) fn is_reserved_container_ident(ident: &str, flags: TokenFlags) -> bool {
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

pub(super) fn is_reserved_grid_ident(ident: &str, flags: TokenFlags) -> bool {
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
    PropertyKind::TransitionProperty
    | PropertyKind::FontPalette
    | PropertyKind::PositionTry
    | PropertyKind::AnchorDecl
    | PropertyKind::AnchorRef
    | PropertyKind::TimelineDecl
    | PropertyKind::TimelineRef
    | PropertyKind::TriggerDecl
    | PropertyKind::TriggerRef => ident.starts_with("--"),
    PropertyKind::Container => !is_reserved_container_ident(ident, TokenFlags::ascii()),
    PropertyKind::GridGeneric
    | PropertyKind::GridTemplateLike
    | PropertyKind::GridTemplateAreas => !is_reserved_grid_ident(ident, TokenFlags::ascii()),
    PropertyKind::Animation
    | PropertyKind::CounterStyleFallback
    | PropertyKind::CounterStyleSystem
    | PropertyKind::CounterStyleSpeakAs
    | PropertyKind::Counter
    | PropertyKind::ViewTransitionName
    | PropertyKind::ViewTransitionGroup
    | PropertyKind::ViewTransitionClass
    | PropertyKind::ViewTransitionTypes
    | PropertyKind::TimelineTriggerShorthand
    | PropertyKind::Generic
    | PropertyKind::Composes
    | PropertyKind::CustomProperty => false,
  }
}

pub(super) fn is_reserved_view_transition_ident(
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
      ViewTransitionProperty::Name | ViewTransitionProperty::Class | ViewTransitionProperty::Types
    ),
    "auto" | "match-element" => kind == ViewTransitionProperty::Name,
    "normal" | "contain" | "nearest" => kind == ViewTransitionProperty::Group,
    _ => false,
  }
}

pub(super) fn is_reserved_container_query_ident(ident: &str, flags: TokenFlags) -> bool {
  let mut lowercase = [0; MAX_CSS_KEYWORD_LEN];
  let Some(ident) = normalize_keyword(ident, flags, &mut lowercase) else {
    return false;
  };
  matches!(ident, "none" | "and" | "or" | "not")
}

pub(super) fn parse_grid_template_area_ranges(
  input: &str,
  offset: Pos,
) -> impl Iterator<Item = Range> + '_ {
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

impl<'s, W: HandleWarning<'s>> LexDependencies<'s, W> {
  pub(super) fn enter_property_value(&mut self, stream: &mut TokenStream<'_, 's>) -> Option<()> {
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
      PropertyKind::CounterStyleSystem => {
        self.declaration.phase = DeclarationPhase::CounterStyleSystem {
          after_extends: false,
        };
      }
      PropertyKind::TimelineTriggerShorthand => {
        self.declaration.phase = DeclarationPhase::TimelineTrigger { seen_name: false };
      }
      PropertyKind::CustomProperty => {
        if self
          .mode_data
          .as_ref()
          .is_some_and(ModeData::is_property_local_mode)
          && let Some(range) = self.declaration.take_pending_custom_property()
          && let Some(name) = dashed_ident_name(stream.lexer().slice(range.start, range.end)?)
        {
          self.push_local_ident_decl(LocalIdentKind::Var, name, range);
        }
        self.declaration.phase = DeclarationPhase::None;
      }
      PropertyKind::Container
      | PropertyKind::CounterStyleFallback
      | PropertyKind::CounterStyleSpeakAs
      | PropertyKind::Counter
      | PropertyKind::GridGeneric
      | PropertyKind::GridTemplateLike
      | PropertyKind::GridTemplateAreas
      | PropertyKind::Generic
      | PropertyKind::Composes
      | PropertyKind::ViewTransitionName
      | PropertyKind::ViewTransitionGroup
      | PropertyKind::ViewTransitionClass
      | PropertyKind::ViewTransitionTypes
      | PropertyKind::TransitionProperty
      | PropertyKind::FontPalette
      | PropertyKind::PositionTry
      | PropertyKind::AnchorDecl
      | PropertyKind::AnchorRef
      | PropertyKind::TimelineDecl
      | PropertyKind::TimelineRef
      | PropertyKind::TriggerDecl
      | PropertyKind::TriggerRef => {
        self.declaration.phase = DeclarationPhase::None;
      }
    }
    self.set_scan_context(stream, ScanContext::for_property(self.declaration.kind));
    Some(())
  }

  pub(super) fn classify_property(
    name: &str,
    flags: TokenFlags,
    property_local_mode: bool,
    current_at_rule_block: Option<AtRuleBlockKind>,
  ) -> PropertyKind {
    let mut normalized = [0; MAX_CSS_KEYWORD_LEN];
    let Some(name) = normalize_keyword(name, flags, &mut normalized) else {
      return PropertyKind::Generic;
    };
    let kind = match name {
      "composes" | "compose-with" => return PropertyKind::Composes,
      "view-transition-name" => return PropertyKind::ViewTransitionName,
      "view-transition-group" => return PropertyKind::ViewTransitionGroup,
      "view-transition-class" => return PropertyKind::ViewTransitionClass,
      "types" => {
        return if current_at_rule_block == Some(AtRuleBlockKind::ViewTransition) {
          PropertyKind::ViewTransitionTypes
        } else {
          PropertyKind::Generic
        };
      }
      "fallback" => {
        return if property_local_mode
          && current_at_rule_block == Some(AtRuleBlockKind::CounterStyle)
        {
          PropertyKind::CounterStyleFallback
        } else {
          PropertyKind::Generic
        };
      }
      "system" => {
        return if property_local_mode
          && current_at_rule_block == Some(AtRuleBlockKind::CounterStyle)
        {
          PropertyKind::CounterStyleSystem
        } else {
          PropertyKind::Generic
        };
      }
      "speak-as" => {
        return if property_local_mode
          && current_at_rule_block == Some(AtRuleBlockKind::CounterStyle)
        {
          PropertyKind::CounterStyleSpeakAs
        } else {
          PropertyKind::Generic
        };
      }
      "animation" | "animation-name" => PropertyKind::Animation,
      "transition" | "transition-property" => PropertyKind::TransitionProperty,
      "list-style" => PropertyKind::ListStyle,
      "list-style-type" => PropertyKind::ListStyleType,
      "counter-reset" | "counter-increment" | "counter-set" => PropertyKind::Counter,
      "font-palette" => PropertyKind::FontPalette,
      "container" | "container-name" => PropertyKind::Container,
      "position-try" | "position-try-fallbacks" => PropertyKind::PositionTry,
      "anchor-name" => PropertyKind::AnchorDecl,
      "position-anchor" | "anchor-scope" => PropertyKind::AnchorRef,
      "scroll-timeline-name"
      | "scroll-timeline"
      | "view-timeline-name"
      | "view-timeline"
      | "pointer-timeline-name"
      | "pointer-timeline" => PropertyKind::TimelineDecl,
      "animation-timeline" | "timeline-scope" | "timeline-trigger-source" => {
        PropertyKind::TimelineRef
      }
      "timeline-trigger-name" | "event-trigger-name" | "event-trigger" => PropertyKind::TriggerDecl,
      "trigger-scope" | "animation-trigger" => PropertyKind::TriggerRef,
      "timeline-trigger" => PropertyKind::TimelineTriggerShorthand,
      "grid-area" | "grid-column" | "grid-column-end" | "grid-column-start" | "grid-row"
      | "grid-row-end" | "grid-row-start" => PropertyKind::GridGeneric,
      "grid" | "grid-template" | "grid-template-columns" | "grid-template-rows" => {
        PropertyKind::GridTemplateLike
      }
      "grid-template-areas" => PropertyKind::GridTemplateAreas,
      _ => {
        if !property_local_mode {
          return PropertyKind::Generic;
        }
        return match strip_vendor_prefix(name) {
          Some("animation" | "animation-name") => PropertyKind::Animation,
          Some("transition" | "transition-property") => PropertyKind::TransitionProperty,
          _ => PropertyKind::Generic,
        };
      }
    };
    if property_local_mode {
      kind
    } else {
      PropertyKind::Generic
    }
  }

  pub(super) fn handle_local_keyframes_dependency(&mut self, lexer: &Lexer<'s>) -> Option<()> {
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

  pub(super) fn handle_local_counter_style_dependency(&mut self, lexer: &Lexer<'s>) -> Option<()> {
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

  pub(super) fn finish_property_value(&mut self, lexer: &mut Lexer<'s>, end: Pos) -> Option<()> {
    if let Some(mode_data) = &mut self.mode_data {
      mode_data.pure_selector = PureSelectorState::Global(end);
      if mode_data.is_property_local_mode() {
        if self.declaration.has_animation() {
          self.handle_local_keyframes_dependency(lexer)?;
        }
        if self.declaration.has_list_style() {
          self.handle_local_counter_style_dependency(lexer)?;
        }
      }
    }
    self.declaration.reset();
    Some(())
  }
}
