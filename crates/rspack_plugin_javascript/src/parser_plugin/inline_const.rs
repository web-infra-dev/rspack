use std::sync::Arc;

use rspack_util::swc::AstSubRangeExt;
use swc_next_ecma_ast::{
  BinaryOperator, Expr, ExprData, VariableDeclaration, VariableDeclarator, VariableKind,
};

use super::JavascriptParserPlugin;
use crate::{
  Atom,
  utils::eval::{
    BasicEvaluatedExpression, evaluate_to_boolean, evaluate_to_null, evaluate_to_number,
    evaluate_to_string, evaluate_to_undefined,
  },
  visitors::{
    JavascriptParser, TagInfoData,
    scope_info::{BindingState, VariableInfoFlags},
  },
};

pub const INLINABLE_CONST_TAG: &str = "inlinable const";
const MAX_TREE_SHAKING_CONST_STRING_LEN: usize = 256;
const MAX_EVALUATED_CONST_STRING_LEN: usize = 4096;

#[derive(Debug, Clone)]
pub enum EvaluatedConstValue {
  Null,
  Undefined,
  Boolean(bool),
  Number(f64),
  String(Arc<str>),
}

#[derive(Debug, Clone)]
pub struct ConstValueData {
  pub value: EvaluatedConstValue,
  top_level_inline: bool,
}

#[derive(Default)]
pub struct ConstValuePlugin {
  inline: bool,
}

impl ConstValuePlugin {
  pub fn new(inline: bool) -> Self {
    Self { inline }
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ConstValuePlugin {
  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if for_name != INLINABLE_CONST_TAG {
      return None;
    }
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let data = ConstValueData::downcast_ref(tag_info.data.as_deref()?);
    if !data.top_level_inline && !parser.evaluating_ns_key {
      return None;
    }
    Some(match &data.value {
      EvaluatedConstValue::Null => evaluate_to_null(start, end),
      EvaluatedConstValue::Undefined => evaluate_to_undefined(start, end),
      EvaluatedConstValue::Boolean(v) => evaluate_to_boolean(*v, start, end),
      EvaluatedConstValue::Number(v) => evaluate_to_number(*v, start, end),
      EvaluatedConstValue::String(v) => evaluate_to_string(v.as_ref().to_owned(), start, end),
    })
  }

  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if parser.active_synthetic_ast.is_some()
      || !matches!(declaration.kind(ast), VariableKind::Const)
    {
      return None;
    }
    let name = declarator.id(ast).as_binding_identifier(ast)?;
    let init = declarator.init(ast)?;
    let top_level_inline = parser.is_top_level_scope() && self.inline;
    if !top_level_inline
      && !(parser
        .compiler_options
        .optimization
        .used_exports
        .is_enable()
        && can_const_expr_evaluate(parser, init, 8))
    {
      return None;
    }
    let value = if let Some(ident) = init.as_identifier_reference(ast)
      && let Some(state) = parser.resolve_identifier_state(ident)
      && let Some(data) = parser.get_variable_tag_data::<ConstValueData>(state, INLINABLE_CONST_TAG)
      && (data.top_level_inline || !top_level_inline)
    {
      data.value.clone()
    } else {
      let evaluated = if top_level_inline {
        parser.evaluate_expression(init)
      } else {
        parser.evaluate_ns_key_expression(init)
      };
      to_evaluated_const_value(&evaluated)?
    };
    parser.tag_variable_with_flags(
      Atom::from(ast.get_utf8(name.name(ast))),
      INLINABLE_CONST_TAG,
      Some(ConstValueData {
        value,
        top_level_inline,
      }),
      VariableInfoFlags::NORMAL,
    );
    None
  }
}

fn can_const_expr_evaluate(parser: &mut JavascriptParser, expr: Expr, depth: u8) -> bool {
  if depth == 0 {
    return false;
  }
  let ast = parser.ast.ast;
  match ast.expr_data(expr) {
    ExprData::BooleanLiteral(_)
    | ExprData::NumericLiteral(_)
    | ExprData::BigIntLiteral(_)
    | ExprData::StringLiteral(_)
    | ExprData::NullLiteral(_)
    | ExprData::MetaProperty(_) => true,
    ExprData::IdentifierReference(ident) => !matches!(
      parser.resolve_identifier_state(ident),
      Some(BindingState::Normal(_))
    ),
    ExprData::UnaryExpression(expr) => {
      can_const_expr_evaluate(parser, expr.argument(ast), depth - 1)
    }
    ExprData::BinaryExpression(expr) => {
      matches!(
        expr.operator(ast),
        BinaryOperator::Add
          | BinaryOperator::StrictEqual
          | BinaryOperator::StrictNotEqual
          | BinaryOperator::Equal
          | BinaryOperator::NotEqual
      ) && can_const_expr_evaluate(parser, expr.left(ast), depth - 1)
        && can_const_expr_evaluate(parser, expr.right(ast), depth - 1)
    }
    ExprData::LogicalExpression(expr) => {
      can_const_expr_evaluate(parser, expr.left(ast), depth - 1)
        && can_const_expr_evaluate(parser, expr.right(ast), depth - 1)
    }
    ExprData::ConditionalExpression(expr) => {
      can_const_expr_evaluate(parser, expr.test(ast), depth - 1)
        && can_const_expr_evaluate(parser, expr.consequent(ast), depth - 1)
        && can_const_expr_evaluate(parser, expr.alternate(ast), depth - 1)
    }
    ExprData::TemplateLiteral(expr) => ast
      .nodes(expr.expressions(ast))
      .all(|e| can_const_expr_evaluate(parser, e, depth - 1)),
    ExprData::MemberExpression(expr) if !expr.computed(ast) && !expr.optional(ast) => {
      can_const_expr_evaluate(parser, expr.object(ast), depth - 1)
    }
    _ => false,
  }
}

impl<'parser> JavascriptParser<'parser> {
  fn evaluate_ns_key_expression(&mut self, expr: Expr) -> BasicEvaluatedExpression<'parser> {
    let prev = std::mem::replace(&mut self.evaluating_ns_key, true);
    let evaluated = self.evaluate_expression(expr);
    self.evaluating_ns_key = prev;
    evaluated
  }

  pub(crate) fn evaluate_tree_shaking_key(&mut self, expr: Expr) -> Option<Atom> {
    if !self.compiler_options.optimization.used_exports.is_enable()
      || self.active_synthetic_ast.is_some()
      || !can_const_expr_evaluate(self, expr, 8)
    {
      return None;
    }
    tree_shaking_key(&self.evaluate_ns_key_expression(expr))
  }
}

fn tree_shaking_key(evaluated: &BasicEvaluatedExpression) -> Option<Atom> {
  if evaluated.could_have_side_effects() || evaluated.is_primitive_type() != Some(true) {
    return None;
  }
  if let Some(bigint) = evaluated.bigint() {
    return Some(bigint.to_string().into());
  }
  evaluated
    .as_string()
    .filter(|s| s.len() <= MAX_TREE_SHAKING_CONST_STRING_LEN)
    .map(Atom::from)
}

pub(super) fn to_evaluated_const_value(
  evaluated: &BasicEvaluatedExpression,
) -> Option<EvaluatedConstValue> {
  if evaluated.could_have_side_effects() {
    None
  } else if evaluated.is_bool() {
    Some(EvaluatedConstValue::Boolean(evaluated.bool()))
  } else if evaluated.is_number() {
    Some(EvaluatedConstValue::Number(evaluated.number()))
  } else if evaluated.is_string() && evaluated.string().len() <= MAX_EVALUATED_CONST_STRING_LEN {
    Some(EvaluatedConstValue::String(Arc::from(evaluated.string())))
  } else if evaluated.is_null() {
    Some(EvaluatedConstValue::Null)
  } else if evaluated.is_undefined() {
    Some(EvaluatedConstValue::Undefined)
  } else {
    None
  }
}
