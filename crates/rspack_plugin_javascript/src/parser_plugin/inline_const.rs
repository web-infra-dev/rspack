use std::sync::Arc;

use swc_next_ecma_ast::{VariableDeclaration, VariableDeclarator, VariableKind};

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
    Some(match value {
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
    if !matches!(declaration.kind(ast), VariableKind::Const) {
      return None;
    }
    let name = declarator.id(ast).as_binding_identifier(ast)?;
    let init = declarator.init(ast)?;
    // An `in` test can guard a missing export even with usedExports disabled.
    if parser.last_esm_import_order != 0
      && parser.active_synthetic_ast.is_none()
      && let Some(symbol) = parser.ast.semantic.symbol_of(name.node_id())
    {
      parser.const_initializers.insert(symbol, init);
    }
    if !self.inline || !parser.is_top_level_scope() {
      return None;
    }
    let value = if let Some(ident) = init.as_identifier_reference(ast)
      && let Some(data) =
        parser.get_tag_data::<ConstValueData>(ast.get_utf8(ident.name(ast)), INLINABLE_CONST_TAG)
    {
      data.value.clone()
    } else {
      to_evaluated_const_value(&parser.evaluate_expression(init))?
    };
    parser.tag_variable_with_flags(
      Atom::from(ast.get_utf8(name.name(ast))),
      INLINABLE_CONST_TAG,
      Some(ConstValueData { value }),
      VariableInfoFlags::NORMAL,
    );
    None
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
