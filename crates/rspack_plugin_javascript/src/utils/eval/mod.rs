mod eval_array_expr;
mod eval_binary_expr;
mod eval_call_expr;
mod eval_cond_expr;
mod eval_lit_expr;
mod eval_member_expr;
mod eval_new_expr;
mod eval_source;
mod eval_tpl_expr;
mod eval_unary_expr;

use std::{borrow::Cow, fmt};

use bitflags::bitflags;
use num_bigint::BigInt;
use rspack_core::{DependencyId, DependencyRange};
use rspack_util::ryu_js;
use swc_next_ecma_ast::{Expr, Span};

pub(crate) use self::eval_source::eval_source_with_warning;
pub use self::{
  eval_array_expr::eval_array_expression,
  eval_binary_expr::{eval_binary_expression, eval_logical_expression},
  eval_call_expr::eval_call_expression,
  eval_cond_expr::eval_cond_expression,
  eval_lit_expr::eval_lit_expr,
  eval_member_expr::{eval_member_expression, eval_member_expression_with_info},
  eval_new_expr::eval_new_expression,
  eval_source::eval_source,
  eval_tpl_expr::{TemplateStringKind, eval_tagged_tpl_expression, eval_tpl_expression},
  eval_unary_expr::eval_unary_expression,
};
use crate::{
  Atom,
  visitors::{AtomMembers, ExportedVariableInfo, MemberRanges, OptionalMembers},
};

type Boolean = bool;
type Number = f64;
type Bigint = num_bigint::BigInt;
// type Array<'a> = &'a ast::ArrayLit;
type String = std::string::String;
type Regexp = (String, String); // (expr, flags)

#[derive(Debug, Clone)]
struct MemberIdentifierData {
  identifier: Atom,
  root_info: ExportedVariableInfo,
  members: AtomMembers,
  members_optionals: OptionalMembers,
  member_ranges: MemberRanges,
}

#[derive(Debug, Clone)]
pub(crate) struct WrappedData<'a> {
  pub(crate) prefix: Option<Box<BasicEvaluatedExpression<'a>>>,
  pub(crate) prefix_parts: Vec<BasicEvaluatedExpression<'a>>,
  pub(crate) postfix: Option<Box<BasicEvaluatedExpression<'a>>>,
  pub(crate) postfix_parts: Vec<BasicEvaluatedExpression<'a>>,
  pub(crate) inner_expressions: Vec<BasicEvaluatedExpression<'a>>,
}

impl<'a> WrappedData<'a> {
  pub(crate) fn push_affix_to_inner(
    affix: Option<Box<BasicEvaluatedExpression<'a>>>,
    parts: Vec<BasicEvaluatedExpression<'a>>,
    inner: &mut Vec<BasicEvaluatedExpression<'a>>,
  ) {
    if !parts.is_empty() {
      inner.extend(parts);
    } else if let Some(affix) = affix {
      inner.push(*affix);
    }
  }

  pub(crate) fn into_affix_parts(
    affix: BasicEvaluatedExpression<'a>,
    parts: Vec<BasicEvaluatedExpression<'a>>,
  ) -> Vec<BasicEvaluatedExpression<'a>> {
    if !parts.is_empty() {
      parts
    } else {
      vec![affix]
    }
  }
}

#[derive(Debug, Clone)]
struct TemplateStringData<'a> {
  // Static quasis occupy the even slots; intervening slots are dynamic expressions.
  parts: Vec<BasicEvaluatedExpression<'a>>,
  kind: TemplateStringKind,
}

#[rspack_cacheable::cacheable]
#[derive(Debug, Clone)]
pub enum DependencyData {
  Dependency(DependencyId),
  Or(
    #[cacheable(omit_bounds)] Box<DependencyData>,
    #[cacheable(omit_bounds)] Box<DependencyData>,
  ),
  And(
    #[cacheable(omit_bounds)] Box<DependencyData>,
    #[cacheable(omit_bounds)] Box<DependencyData>,
  ),
  Not(#[cacheable(omit_bounds)] Box<DependencyData>),
}

impl DependencyData {
  pub fn or(self, other: DependencyData) -> Self {
    DependencyData::Or(Box::new(self), Box::new(other))
  }

  pub fn and(self, other: DependencyData) -> Self {
    DependencyData::And(Box::new(self), Box::new(other))
  }

  #[allow(clippy::should_implement_trait)]
  pub fn not(self) -> Self {
    DependencyData::Not(Box::new(self))
  }
}

#[derive(Debug, Clone)]
enum Payload<'a> {
  // Compile time value
  Undefined,
  Null,
  // AST-backed strings borrow their storage; computed strings own it.
  String(Cow<'a, str>),
  Number(Number),
  Boolean(Boolean),
  RegExp(Box<Regexp>),
  ConstArray(Vec<String>),
  BigInt(Bigint),
  // Non-compile time value
  Conditional(Vec<BasicEvaluatedExpression<'a>>),
  Array(Vec<BasicEvaluatedExpression<'a>>),
  Wrapped(Box<WrappedData<'a>>),
  // Keep plain identifiers inline. Only member expressions need path storage.
  Identifier(Atom, ExportedVariableInfo),
  MemberIdentifier(Box<MemberIdentifierData>),
  Dependency(DependencyData),
  TemplateString(Box<TemplateStringData<'a>>),
  Unknown,
}

#[derive(Clone, Copy)]
struct EvaluatedExpression {
  expression: Expr,
  /// Synthetic expressions are handles into a separately parsed flat AST.
  /// Ordinary expressions use the parser's current AST and leave this empty.
  ast: Option<usize>,
}

impl fmt::Debug for EvaluatedExpression {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("EvaluatedExpression")
      .field("expression", &self.expression)
      .field("has_synthetic_ast", &self.ast.is_some())
      .finish()
  }
}

fn js_number_to_int32(n: f64) -> i32 {
  if !n.is_finite() {
    return 0;
  }
  (n.trunc().rem_euclid(4_294_967_296.0) as u32) as i32
}

#[derive(Debug, Clone)]
pub struct BasicEvaluatedExpression<'a> {
  // The handle is meaningful only with the parser-owned AST used for this evaluation.
  expression: Option<EvaluatedExpression>,
  payload: Payload<'a>,
  range: Option<DependencyRange>,
  falsy: bool,
  truthy: bool,
  side_effects: bool,
  nullish: Option<bool>,
}

impl Default for BasicEvaluatedExpression<'_> {
  fn default() -> Self {
    Self::new()
  }
}

impl<'a> BasicEvaluatedExpression<'a> {
  pub fn new() -> Self {
    Self {
      expression: None,
      payload: Payload::Unknown,
      range: None,
      falsy: false,
      truthy: false,
      side_effects: true,
      nullish: None,
    }
  }

  pub fn with_range(start: u32, end: u32) -> Self {
    let mut expr = BasicEvaluatedExpression::new();
    expr.set_range(start, end);
    expr
  }

  // pub fn is_unknown(&self) -> bool {
  //   matches!(self.ty, Ty::Unknown)
  // }

  pub fn is_identifier(&self) -> bool {
    matches!(
      self.payload,
      Payload::Identifier(..) | Payload::MemberIdentifier(_)
    )
  }

  pub fn is_dependency(&self) -> bool {
    matches!(self.payload, Payload::Dependency(_))
  }

  pub fn is_null(&self) -> bool {
    matches!(self.payload, Payload::Null)
  }

  pub fn is_unknown(&self) -> bool {
    matches!(self.payload, Payload::Unknown)
  }

  pub fn is_undefined(&self) -> bool {
    matches!(self.payload, Payload::Undefined)
  }

  pub fn is_conditional(&self) -> bool {
    matches!(self.payload, Payload::Conditional(_))
  }

  pub fn is_string(&self) -> bool {
    matches!(self.payload, Payload::String(_))
  }

  pub fn is_bool(&self) -> bool {
    matches!(self.payload, Payload::Boolean(_))
  }

  pub fn is_array(&self) -> bool {
    matches!(self.payload, Payload::Array(_))
  }

  pub fn is_const_array(&self) -> bool {
    matches!(self.payload, Payload::ConstArray(_))
  }

  pub fn is_wrapped(&self) -> bool {
    matches!(self.payload, Payload::Wrapped(_))
  }

  pub fn is_number(&self) -> bool {
    matches!(self.payload, Payload::Number(_))
  }

  pub fn is_bigint(&self) -> bool {
    matches!(self.payload, Payload::BigInt(_))
  }

  pub fn is_template_string(&self) -> bool {
    matches!(self.payload, Payload::TemplateString { .. })
  }

  pub fn is_regexp(&self) -> bool {
    matches!(self.payload, Payload::RegExp(_))
  }

  pub fn is_compile_time_value(&self) -> bool {
    matches!(
      self.payload,
      Payload::Undefined
        | Payload::Null
        | Payload::String(_)
        | Payload::Number(_)
        | Payload::Boolean(_)
        | Payload::RegExp(_)
        | Payload::ConstArray(_)
        | Payload::BigInt(_)
    )
  }

  pub fn is_nullish(&self) -> Option<bool> {
    self.nullish
  }

  pub fn is_primitive_type(&self) -> Option<bool> {
    match self.payload {
      Payload::Undefined
      | Payload::Null
      | Payload::String(_)
      | Payload::Number(_)
      | Payload::Boolean(_)
      | Payload::BigInt(_)
      | Payload::Wrapped(_)
      | Payload::TemplateString { .. } => Some(true),
      Payload::RegExp(_) | Payload::Array(_) | Payload::ConstArray(_) => Some(false),
      _ => None,
    }
  }

  pub fn as_number(&self) -> Option<f64> {
    if self.is_bool() {
      Some(if self.bool() { 1_f64 } else { 0_f64 })
    } else if self.is_null() {
      Some(0_f64)
    } else if self.is_string() {
      match self.string() {
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        s => {
          let rest = s.strip_prefix(['+', '-']).unwrap_or(s);
          if rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
          {
            s.parse::<f64>().ok()
          } else if s.parse::<f64>().is_ok() {
            Some(f64::NAN)
          } else {
            None
          }
        }
      }
    } else if self.is_number() {
      Some(self.number())
    } else {
      None
    }
  }

  pub fn as_int(&self) -> Option<i32> {
    if self.is_bool() {
      Some(if self.bool() { 1_i32 } else { 0_i32 })
    } else if self.is_null() {
      Some(0_i32)
    } else if self.is_string() {
      let s = self.string();
      if !s.is_ascii() {
        return None;
      }
      let s = s.trim();
      if s.is_empty() {
        Some(0)
      } else {
        s.parse::<f64>()
          .ok()
          .filter(|n| n.is_finite())
          .map(js_number_to_int32)
      }
    } else if self.is_number() {
      Some(js_number_to_int32(self.number()))
    } else {
      None
    }
  }

  pub fn as_string(&self) -> Option<std::string::String> {
    if self.is_bool() {
      Some(self.bool().to_string())
    } else if self.is_null() {
      Some("null".to_string())
    } else if self.is_undefined() {
      Some("undefined".to_string())
    } else if self.is_string() {
      Some(self.string().to_owned())
    } else if self.is_number() {
      Some(ryu_js::Buffer::new().format(self.number()).to_owned())
    } else if self.is_const_array() {
      Some(self.array().join(","))
    } else if self.is_array() {
      let mut result = String::new();
      for (index, item) in self.items().iter().enumerate() {
        if index != 0 {
          result.push(',');
        }
        if !item.is_null() && !item.is_undefined() {
          result.push_str(&item.as_string()?);
        }
      }
      Some(result)
    } else if self.is_template_string() {
      let mut s = String::new();
      for p in self.parts() {
        {
          let p = p.as_string()?;
          s += &p;
        }
      }
      Some(s)
    } else {
      None
    }
  }

  pub fn as_bool(&self) -> Option<Boolean> {
    if self.truthy {
      Some(true)
    } else if self.falsy || self.nullish == Some(true) || self.is_null() || self.is_undefined() {
      Some(false)
    } else if self.is_bool() {
      Some(self.bool())
    } else if self.is_string() {
      Some(!self.string().is_empty())
    } else if self.is_number() {
      let n = self.number();
      Some(n != 0.0 && !n.is_nan())
    } else {
      None
    }
  }

  pub fn as_nullish(&self) -> Option<bool> {
    let nullish = self.is_nullish();
    if nullish == Some(true) || self.is_null() || self.is_undefined() {
      Some(true)
    } else if nullish == Some(false)
      || self.is_bool()
      || self.is_string()
      || self.is_template_string()
    {
      Some(false)
    } else {
      None
    }
  }

  pub fn compare_compile_time_value(&self, b: &BasicEvaluatedExpression) -> bool {
    match (&self.payload, &b.payload) {
      (Payload::Undefined, Payload::Undefined) => true,
      (Payload::Null, Payload::Null) => true,
      (Payload::String(a), Payload::String(b)) => a == b,
      (Payload::Number(a), Payload::Number(b)) => a == b,
      (Payload::Boolean(a), Payload::Boolean(b)) => a == b,
      (Payload::RegExp(_), Payload::RegExp(_)) => false, // FIXME: maybe we can use std::ptr::eq
      (Payload::BigInt(a), Payload::BigInt(b)) => a == b,
      _ => false,
    }
  }

  pub fn could_have_side_effects(&self) -> bool {
    self.side_effects
  }

  pub fn set_side_effects(&mut self, side_effects: bool) {
    self.side_effects = side_effects
  }

  pub fn set_null(&mut self) {
    self.payload = Payload::Null;
    self.side_effects = false
  }

  pub fn set_undefined(&mut self) {
    self.payload = Payload::Undefined;
    self.side_effects = false;
  }

  pub fn set_number(&mut self, number: Number) {
    self.payload = Payload::Number(number);
    self.side_effects = false;
  }

  pub fn set_bigint(&mut self, bigint: BigInt) {
    self.payload = Payload::BigInt(bigint);
    self.side_effects = false;
  }

  pub fn set_truthy(&mut self) {
    self.falsy = false;
    self.truthy = true;
    self.nullish = Some(false);
  }

  pub fn set_falsy(&mut self) {
    self.falsy = true;
    self.truthy = false;
  }

  pub fn set_nullish(&mut self, nullish: bool) {
    self.nullish = Some(nullish);
    if nullish {
      self.set_falsy()
    }
  }

  pub fn set_items(&mut self, items: Vec<BasicEvaluatedExpression<'a>>) {
    self.side_effects = items.iter().any(|item| item.could_have_side_effects());
    self.payload = Payload::Array(items);
  }

  pub fn set_array(&mut self, array: Vec<String>) {
    self.payload = Payload::ConstArray(array);
    self.side_effects = false;
  }

  pub fn options(&self) -> &Vec<BasicEvaluatedExpression<'_>> {
    match &self.payload {
      Payload::Conditional(options) => options,
      _ => panic!("options should not empty"),
    }
  }

  pub fn set_options(&mut self, options: Option<Vec<BasicEvaluatedExpression<'a>>>) {
    self.payload = Payload::Conditional(options.unwrap_or_default());
    self.side_effects = true;
  }

  pub fn add_options(&mut self, options: Vec<BasicEvaluatedExpression<'a>>) {
    match &mut self.payload {
      Payload::Conditional(old) => old.extend(options),
      _ => {
        self.payload = Payload::Conditional(options);
        self.side_effects = true;
      }
    }
  }

  pub fn set_identifier(
    &mut self,
    name: Atom,
    root_info: ExportedVariableInfo,
    member_path: Option<(AtomMembers, OptionalMembers, MemberRanges)>,
  ) {
    self.payload = match member_path {
      Some((members, members_optionals, member_ranges)) => {
        Payload::MemberIdentifier(Box::new(MemberIdentifierData {
          identifier: name,
          root_info,
          members,
          members_optionals,
          member_ranges,
        }))
      }
      None => Payload::Identifier(name, root_info),
    };
    self.side_effects = true;
  }

  pub(crate) fn strip_member_path(&mut self) {
    if matches!(self.payload, Payload::MemberIdentifier(_))
      && let Payload::MemberIdentifier(member) =
        std::mem::replace(&mut self.payload, Payload::Unknown)
    {
      self.payload = Payload::Identifier(member.identifier, member.root_info);
    }
  }

  pub fn set_dependency(&mut self, dep_data: DependencyData) {
    self.payload = Payload::Dependency(dep_data);
    self.side_effects = true;
  }

  pub fn set_bool(&mut self, boolean: Boolean) {
    self.payload = Payload::Boolean(boolean);
    self.side_effects = false
  }

  pub fn set_range(&mut self, start: u32, end: u32) {
    self.range = Some(DependencyRange::new(start, end))
  }

  pub fn set_template_string(
    &mut self,
    parts: Vec<BasicEvaluatedExpression<'a>>,
    kind: TemplateStringKind,
  ) {
    self.side_effects = parts.iter().any(|p| p.side_effects);
    self.payload = Payload::TemplateString(Box::new(TemplateStringData { parts, kind }));
  }

  pub fn set_string(&mut self, string: impl Into<Cow<'a, str>>) {
    self.payload = Payload::String(string.into());
    self.side_effects = false;
  }

  pub fn set_regexp(&mut self, regexp: String, flags: String) {
    self.payload = Payload::RegExp(Box::new((regexp, flags)));
    self.side_effects = false;
  }

  pub fn set_wrapped(
    &mut self,
    prefix: Option<BasicEvaluatedExpression<'a>>,
    postfix: Option<BasicEvaluatedExpression<'a>>,
    inner_expressions: Vec<BasicEvaluatedExpression<'a>>,
  ) {
    self.set_wrapped_data(WrappedData {
      prefix: prefix.map(Box::new),
      prefix_parts: Vec::new(),
      postfix: postfix.map(Box::new),
      postfix_parts: Vec::new(),
      inner_expressions,
    });
  }

  pub(crate) fn set_wrapped_data(&mut self, data: WrappedData<'a>) {
    self.payload = Payload::Wrapped(Box::new(data));
    self.side_effects = true;
  }

  pub fn string(&self) -> &str {
    match &self.payload {
      Payload::String(string) => string,
      _ => panic!("make sure string exist"),
    }
  }

  pub fn bigint(&self) -> Option<&BigInt> {
    match &self.payload {
      Payload::BigInt(bigint) => Some(bigint),
      _ => None,
    }
  }

  pub fn identifier(&self) -> &Atom {
    assert!(self.is_identifier());
    match &self.payload {
      Payload::Identifier(name, _) => name,
      Payload::MemberIdentifier(identifier) => &identifier.identifier,
      _ => panic!("make sure identifier exist"),
    }
  }

  pub fn root_info(&self) -> &ExportedVariableInfo {
    assert!(self.is_identifier());
    match &self.payload {
      Payload::Identifier(_, root_info) => root_info,
      Payload::MemberIdentifier(identifier) => &identifier.root_info,
      _ => panic!("make sure identifier exist"),
    }
  }

  pub fn members(&self) -> Option<&AtomMembers> {
    assert!(self.is_identifier());
    match &self.payload {
      Payload::Identifier(..) => None,
      Payload::MemberIdentifier(path) => Some(&path.members),
      _ => panic!("make sure identifier exist"),
    }
  }

  pub fn member_path(&self) -> Option<(&[Atom], &[bool], &[Span])> {
    assert!(self.is_identifier());
    match &self.payload {
      Payload::Identifier(..) => None,
      Payload::MemberIdentifier(path) => Some((
        path.members.as_slice(),
        path.members_optionals.as_slice(),
        path.member_ranges.as_slice(),
      )),
      _ => panic!("make sure identifier exist"),
    }
  }

  pub fn into_dependency(self) -> DependencyData {
    match self.payload {
      Payload::Dependency(dep_data) => dep_data,
      _ => panic!("make sure dependency exist"),
    }
  }

  pub fn regexp(&self) -> &Regexp {
    match &self.payload {
      Payload::RegExp(regexp) => regexp,
      _ => panic!("make sure regexp exist"),
    }
  }

  pub fn bool(&self) -> Boolean {
    match &self.payload {
      Payload::Boolean(boolean) => *boolean,
      _ => panic!("make sure bool exist"),
    }
  }

  pub fn range(&self) -> (u32, u32) {
    let range = self.range.expect("range should not empty");
    (range.start, range.end)
  }

  pub fn prefix(&self) -> Option<&BasicEvaluatedExpression<'a>> {
    assert!(self.is_wrapped(), "prefix is only used in wrapped");
    match &self.payload {
      Payload::Wrapped(wrapped) => wrapped.prefix.as_deref(),
      _ => panic!("prefix is only used in wrapped"),
    }
  }

  pub(crate) fn prefix_ranges(&self) -> Vec<(u32, u32)> {
    assert!(self.is_wrapped(), "prefix_ranges is only used in wrapped");
    match &self.payload {
      Payload::Wrapped(wrapped) => {
        if !wrapped.prefix_parts.is_empty() {
          wrapped.prefix_parts.iter().map(|p| p.range()).collect()
        } else {
          wrapped
            .prefix
            .as_deref()
            .map_or_default(|p| vec![p.range()])
        }
      }
      _ => panic!("prefix_ranges is only used in wrapped"),
    }
  }

  pub fn postfix(&self) -> Option<&BasicEvaluatedExpression<'a>> {
    assert!(self.is_wrapped(), "postfix is only used in wrapped");
    match &self.payload {
      Payload::Wrapped(wrapped) => wrapped.postfix.as_deref(),
      _ => panic!("postfix is only used in wrapped"),
    }
  }

  pub(crate) fn postfix_ranges(&self) -> Vec<(u32, u32)> {
    assert!(self.is_wrapped(), "postfix_ranges is only used in wrapped");
    match &self.payload {
      Payload::Wrapped(wrapped) => {
        if !wrapped.postfix_parts.is_empty() {
          wrapped.postfix_parts.iter().map(|p| p.range()).collect()
        } else {
          wrapped
            .postfix
            .as_deref()
            .map_or_default(|p| vec![p.range()])
        }
      }
      _ => panic!("postfix_ranges is only used in wrapped"),
    }
  }

  pub fn wrapped_inner_expressions(&self) -> Option<&[BasicEvaluatedExpression<'a>]> {
    assert!(
      self.is_wrapped(),
      "wrapped_inner_expressions is only used in wrapped"
    );
    match &self.payload {
      Payload::Wrapped(wrapped) => Some(wrapped.inner_expressions.as_slice()),
      _ => panic!("wrapped_inner_expressions is only used in wrapped"),
    }
  }

  pub fn template_string_kind(&self) -> TemplateStringKind {
    assert!(self.is_template_string());
    match &self.payload {
      Payload::TemplateString(tpl) => tpl.kind,
      _ => panic!("make sure template string exist"),
    }
  }

  pub fn parts(&self) -> &Vec<BasicEvaluatedExpression<'a>> {
    assert!(self.is_template_string());
    match &self.payload {
      Payload::TemplateString(tpl) => &tpl.parts,
      _ => panic!("make sure template string exist"),
    }
  }

  pub fn quasis(
    &self,
  ) -> impl DoubleEndedIterator<Item = &BasicEvaluatedExpression<'a>> + ExactSizeIterator {
    self.parts().iter().step_by(2)
  }

  pub fn items(&self) -> &Vec<BasicEvaluatedExpression<'_>> {
    assert!(self.is_array());
    match &self.payload {
      Payload::Array(items) => items,
      _ => panic!("items must exists for array"),
    }
  }

  pub fn array(&self) -> &Vec<String> {
    assert!(self.is_const_array());
    match &self.payload {
      Payload::ConstArray(array) => array,
      _ => panic!("array must exists for const array"),
    }
  }

  pub fn number(&self) -> Number {
    assert!(self.is_number());
    match &self.payload {
      Payload::Number(number) => *number,
      _ => panic!("number must exists in ty::number"),
    }
  }

  pub fn into_options(self) -> Option<Vec<BasicEvaluatedExpression<'a>>> {
    match self.payload {
      Payload::Conditional(options) => Some(options),
      _ => None,
    }
  }

  pub(crate) fn into_wrapped_data(self) -> Option<WrappedData<'a>> {
    match self.payload {
      Payload::Wrapped(tpl) => Some(*tpl),
      _ => None,
    }
  }

  pub fn into_wrapped(
    self,
  ) -> Option<(
    Option<BasicEvaluatedExpression<'a>>,
    Option<BasicEvaluatedExpression<'a>>,
    Vec<BasicEvaluatedExpression<'a>>,
  )> {
    match self.payload {
      Payload::Wrapped(tpl) => Some((
        tpl.prefix.map(|p| *p),
        tpl.postfix.map(|p| *p),
        tpl.inner_expressions,
      )),
      _ => None,
    }
  }

  pub fn range_ref(&self) -> Option<&DependencyRange> {
    self.range.as_ref()
  }

  pub fn set_expression(&mut self, expression: Option<Expr>) {
    self.set_expression_with_ast(expression, None);
  }

  pub fn with_expression(mut self, expression: Option<Expr>) -> Self {
    self.set_expression(expression);
    self
  }

  pub fn expression(&self) -> Option<Expr> {
    self.expression.map(|expression| expression.expression)
  }

  pub(crate) fn expression_ast(&self) -> Option<usize> {
    self.expression.and_then(|expression| expression.ast)
  }

  pub(crate) fn with_expression_ast(
    mut self,
    expression: Option<Expr>,
    ast: Option<usize>,
  ) -> Self {
    self.set_expression_with_ast(expression, ast);
    self
  }

  fn set_expression_with_ast(&mut self, expression: Option<Expr>, ast: Option<usize>) {
    self.expression = expression.map(|expression| EvaluatedExpression { expression, ast });
  }
}

pub fn evaluate_to_string<'a>(
  value: impl Into<Cow<'a, str>>,
  start: u32,
  end: u32,
) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_string(value);
  eval
}

pub fn evaluate_to_number<'a>(value: f64, start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_number(value);
  eval
}

pub fn evaluate_to_boolean<'a>(value: bool, start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_bool(value);
  eval
}

pub fn evaluate_to_null<'a>(start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_null();
  eval
}

pub fn evaluate_to_undefined<'a>(start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_undefined();
  eval
}

pub fn evaluate_to_identifier<'a>(
  identifier: Atom,
  root_info: Atom,
  truthy: Option<bool>,
  start: u32,
  end: u32,
) -> BasicEvaluatedExpression<'a> {
  let mut eval = BasicEvaluatedExpression::with_range(start, end);
  eval.set_identifier(identifier, ExportedVariableInfo::Name(root_info), None);
  eval.set_side_effects(false);
  match truthy {
    Some(v) => {
      if v {
        eval.set_truthy();
      } else {
        eval.set_falsy();
      }
    }
    None => eval.set_nullish(true),
  };
  eval
}

bitflags! {
  struct RegExpFlag: u8 {
    const FLAG_Y = 1 << 0;
    const FLAG_M = 1 << 1;
    const FLAG_I = 1 << 2;
    const FLAG_G = 1 << 3;
  }
}

pub fn is_valid_reg_exp_flags(flags: &str) -> bool {
  if flags.is_empty() {
    true
  } else if flags.len() > 4 {
    false
  } else {
    let mut remaining = RegExpFlag::empty();
    for c in flags.as_bytes() {
      match *c {
        b'g' => {
          if remaining.contains(RegExpFlag::FLAG_G) {
            return false;
          }
          remaining.insert(RegExpFlag::FLAG_G);
        }
        b'i' => {
          if remaining.contains(RegExpFlag::FLAG_I) {
            return false;
          }
          remaining.insert(RegExpFlag::FLAG_I);
        }
        b'm' => {
          if remaining.contains(RegExpFlag::FLAG_M) {
            return false;
          }
          remaining.insert(RegExpFlag::FLAG_M);
        }
        b'y' => {
          if remaining.contains(RegExpFlag::FLAG_Y) {
            return false;
          }
          remaining.insert(RegExpFlag::FLAG_Y);
        }
        _ => return false,
      }
    }
    true
  }
}
