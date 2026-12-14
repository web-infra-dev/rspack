use std::sync::Arc;

use swc_next_ecma_ast::{VariableDeclaration, VariableDeclarator, VariableKind};

use super::JavascriptParserPlugin;
use crate::{
  Atom,
  utils::eval::{
    BasicEvaluatedExpression, evaluate_to_boolean, evaluate_to_null, evaluate_to_number,
    evaluate_to_string, evaluate_to_undefined,
  },
  visitors::{JavascriptParser, PropertyKeyKind, TagInfoData, scope_info::VariableInfoFlags},
};

pub const INLINABLE_CONST_TAG: &str = "inlinable const";
const EVALUATED_CONST_TAG: &str = "evaluated const";
const KEY_CONST_TAG: &str = "local const for property keys";
const MAX_EVALUATED_CONST_STRING_LEN: usize = 4096;

#[derive(Debug, Clone)]
pub enum EvaluatedConstValue {
  Null,
  Undefined,
  Boolean(bool),
  Number(f64),
  // Bound the size of a tag regardless of how many aliases reference it.
  BigInt(i128),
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
    let kind = match for_name {
      INLINABLE_CONST_TAG => PropertyKeyKind::Preserve,
      KEY_CONST_TAG if parser.key_evaluation.is_some() => PropertyKeyKind::Preserve,
      EVALUATED_CONST_TAG => PropertyKeyKind::Runtime,
      _ => return None,
    };
    // Propagate constants so intra-module consumers and subsequent const declarations can evaluate
    // them independent of the cross-module inlineExports SHORT_SIZE threshold.
    let tag_info = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    let data = ConstValueData::downcast_ref(tag_info.data.as_deref()?);
    if let Some(state) = &mut parser.key_evaluation {
      state.kind = state.kind.max(kind);
      if let EvaluatedConstValue::String(value) = &data.value {
        state.charge(value.len())?;
      }
    }
    Some(match &data.value {
      EvaluatedConstValue::Null => evaluate_to_null(start, end),
      EvaluatedConstValue::Undefined => evaluate_to_undefined(start, end),
      EvaluatedConstValue::Boolean(v) => evaluate_to_boolean(*v, start, end),
      EvaluatedConstValue::BigInt(v) => {
        let mut result = BasicEvaluatedExpression::with_range(start, end);
        result.set_bigint((*v).into());
        result
      }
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
    let inline = self.inline && parser.is_top_level_scope();
    // Evaluate once in the declaration scope. Local values are only visible
    // during property-key inference, never during ordinary constant folding.
    let (evaluated, kind) = parser.evaluate_key_expression(init, inline, false)?;
    let value = to_evaluated_const_value(&evaluated)?;
    // Keep top-level request evaluation without treating calls as export keys
    // or inlining their result in another module.
    let tag = match kind {
      PropertyKeyKind::Runtime => inline.then_some(EVALUATED_CONST_TAG)?,
      _ if inline && !matches!(value, EvaluatedConstValue::BigInt(_)) => INLINABLE_CONST_TAG,
      _ => KEY_CONST_TAG,
    };
    parser.tag_variable_with_flags(
      Atom::from(ast.get_utf8(name.name(ast))),
      tag,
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
  } else if let Some(bigint) = evaluated.bigint() {
    bigint.try_into().ok().map(EvaluatedConstValue::BigInt)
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
