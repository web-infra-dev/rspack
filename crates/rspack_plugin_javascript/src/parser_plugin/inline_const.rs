use std::sync::Arc;

use swc_next_ecma_ast::{VariableDeclaration, VariableDeclarator, VariableKind};

use super::JavascriptParserPlugin;
use crate::{
  Atom,
  utils::eval::{
    BasicEvaluatedExpression, evaluate_to_boolean, evaluate_to_null, evaluate_to_number,
    evaluate_to_string, evaluate_to_undefined,
  },
  visitors::{
    CallHooksName, JavascriptParser, PropertyKeyKind, TagInfoData,
    scope_info::{TagInfo, VariableInfoFlags},
  },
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

impl ConstValueData {
  fn from_tag(tag: &TagInfo) -> Option<(&Self, PropertyKeyKind)> {
    let kind = match tag.tag {
      INLINABLE_CONST_TAG | KEY_CONST_TAG => PropertyKeyKind::Preserve,
      EVALUATED_CONST_TAG => PropertyKeyKind::Runtime,
      _ => return None,
    };
    Some((Self::downcast_ref(tag.data.as_deref()?), kind))
  }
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
    let tag = parser
      .definitions_db
      .expect_get_tag_info(parser.current_tag_info?);
    if tag.tag != for_name || (for_name == KEY_CONST_TAG && parser.key_evaluation.is_none()) {
      return None;
    }
    let (data, kind) = ConstValueData::from_tag(tag)?;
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
    // Resolve aliases in the declaration scope and share their stored strings.
    let alias = init.as_identifier_reference(ast).and_then(|id| {
      id.call_hooks_name(parser, |parser, _| {
        let tag = parser
          .definitions_db
          .expect_get_tag_info(parser.current_tag_info?);
        let (data, kind) = ConstValueData::from_tag(tag)?;
        Some((data.value.clone(), kind))
      })
    });
    let (value, kind) = alias.or_else(|| {
      let (evaluated, kind) = parser.evaluate_key_expression(init, inline, false)?;
      Some((to_evaluated_const_value(&evaluated)?, kind))
    })?;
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
