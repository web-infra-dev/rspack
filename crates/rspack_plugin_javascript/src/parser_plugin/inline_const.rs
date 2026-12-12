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
  visitors::{JavascriptParser, TagInfoData, scope_info::VariableInfoFlags},
};

pub const INLINABLE_CONST_TAG: &str = "inlinable const";
const MAX_PROPERTY_KEY_LEN: usize = 256;
const MAX_EVALUATED_CONST_STRING_LEN: usize = 4096;

#[derive(Debug, Clone)]
pub enum EvaluatedConstValue {
  Null,
  Undefined,
  Boolean(bool),
  Number(f64),
  String(Arc<str>),
}

impl EvaluatedConstValue {
  pub(crate) fn to_expression<'a>(&self, start: u32, end: u32) -> BasicEvaluatedExpression<'a> {
    match self {
      EvaluatedConstValue::Null => evaluate_to_null(start, end),
      EvaluatedConstValue::Undefined => evaluate_to_undefined(start, end),
      EvaluatedConstValue::Boolean(v) => evaluate_to_boolean(*v, start, end),
      EvaluatedConstValue::Number(v) => evaluate_to_number(*v, start, end),
      EvaluatedConstValue::String(v) => evaluate_to_string(v.as_ref().to_owned(), start, end),
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertyKeyUsage {
  Reference,
  Rewrite,
}

#[derive(Debug, Clone)]
pub struct ConstValueData {
  pub value: EvaluatedConstValue,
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

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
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
    // Propagate constants so intra-module consumers and subsequent const declarations can evaluate
    // them independent of the cross-module inlineExports SHORT_SIZE threshold.
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let value = &ConstValueData::downcast_ref(tag_info.data.as_deref()?).value;
    Some(value.to_expression(start, end))
  }

  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if !matches!(declaration.kind(ast), VariableKind::Const) {
      return None;
    }
    let name = declarator.id(ast).as_binding_identifier(ast)?;
    let init = declarator.init(ast)?;
    let inline = self.inline && parser.is_top_level_scope();
    let key_symbol = parser
      .ast
      .semantic
      .symbol_of(name.node_id())
      .filter(|_| parser.can_evaluate_property_key(init));
    if !inline && key_symbol.is_none() {
      return None;
    }
    let value = if let Some(ident) = init.as_identifier_reference(ast)
      && let Some(data) =
        parser.get_tag_data::<ConstValueData>(ast.get_utf8(ident.name(ast)), INLINABLE_CONST_TAG)
    {
      data.value.clone()
    } else {
      let evaluated = if inline {
        parser.evaluate_expression(init)
      } else {
        parser.evaluate_property_key(init, PropertyKeyUsage::Reference)
      };
      to_evaluated_const_value(&evaluated)?
    };
    if let Some(symbol) = key_symbol {
      parser.const_property_keys.insert(symbol, value.clone());
    }
    if inline {
      parser.tag_variable_with_flags(
        Atom::from(ast.get_utf8(name.name(ast))),
        INLINABLE_CONST_TAG,
        Some(ConstValueData { value }),
        VariableInfoFlags::NORMAL,
      );
    }
    None
  }
}

impl<'parser> JavascriptParser<'parser> {
  fn is_property_key_expression(&self, expr: Expr, depth: u8) -> bool {
    if depth == 0 {
      return false;
    }
    let ast = self.ast.ast;
    let child = |expr| self.is_property_key_expression(expr, depth - 1);
    match ast.expr_data(expr) {
      ExprData::BooleanLiteral(_)
      | ExprData::NumericLiteral(_)
      | ExprData::BigIntLiteral(_)
      | ExprData::StringLiteral(_)
      | ExprData::NullLiteral(_)
      | ExprData::MetaProperty(_) => true,
      ExprData::IdentifierReference(ident) => {
        let semantic = self.ast.semantic;
        semantic.reference_of(ident.node_id()).is_some_and(|id| {
          let reference = semantic.reference(id);
          !reference.flags.is_uncertain()
            && reference
              .symbol
              .is_none_or(|symbol| self.const_property_keys.contains_key(&symbol))
        })
      }

      ExprData::UnaryExpression(expr) => child(expr.argument(ast)),
      ExprData::BinaryExpression(expr) => {
        matches!(
          expr.operator(ast),
          BinaryOperator::Add
            | BinaryOperator::StrictEqual
            | BinaryOperator::StrictNotEqual
            | BinaryOperator::Equal
            | BinaryOperator::NotEqual
        ) && child(expr.left(ast))
          && child(expr.right(ast))
      }
      ExprData::LogicalExpression(expr) => child(expr.left(ast)) && child(expr.right(ast)),
      ExprData::ConditionalExpression(expr) => {
        child(expr.test(ast)) && child(expr.consequent(ast)) && child(expr.alternate(ast))
      }
      ExprData::TemplateLiteral(expr) => ast.nodes(expr.expressions(ast)).all(child),
      ExprData::MemberExpression(expr) => {
        !expr.computed(ast) && !expr.optional(ast) && child(expr.object(ast))
      }
      _ => false,
    }
  }

  fn can_evaluate_property_key(&self, expr: Expr) -> bool {
    self.active_synthetic_ast.is_none()
      && self.compiler_options.optimization.used_exports.is_enable()
      && self.is_property_key_expression(expr, 8)
  }

  pub(crate) fn evaluate_property_key(
    &mut self,
    expr: Expr,
    usage: PropertyKeyUsage,
  ) -> BasicEvaluatedExpression<'parser> {
    if !self.compiler_options.optimization.used_exports.is_enable()
      || self.active_synthetic_ast.is_some()
    {
      return self.evaluate_expression(expr);
    }
    let previous = self.property_key_usage.replace(usage);
    let value = self.evaluate_expression(expr);
    self.property_key_usage = previous;
    value
  }

  pub(crate) fn evaluate_tree_shaking_key(&mut self, expr: Expr) -> Option<Atom> {
    if !self.can_evaluate_property_key(expr) {
      return None;
    }
    let value = self.evaluate_property_key(expr, PropertyKeyUsage::Reference);
    if value.could_have_side_effects() || value.is_primitive_type() != Some(true) {
      return None;
    }
    let key = match value.bigint() {
      Some(bigint) => bigint.to_string(),
      None => value.as_string()?,
    };
    (key.len() <= MAX_PROPERTY_KEY_LEN).then(|| Atom::from(key))
  }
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
