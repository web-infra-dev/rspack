use rspack_util::SpanExt;
use swc_next_ecma_ast::{ConditionalExpression, GetSpan};

use super::BasicEvaluatedExpression;
use crate::visitors::JavascriptParser;

#[inline]
pub fn eval_cond_expression<'parser>(
  parser: &mut JavascriptParser<'parser>,
  expression: ConditionalExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = parser.ast();
  let test = expression.test(ast);
  let consequent_expr = expression.consequent(ast);
  let alternate_expr = expression.alternate(ast);
  let span = expression.span(ast);
  let condition = parser.evaluate_expression(test);
  let mut result = if let Some(value) = condition.as_bool() {
    let mut selected = parser.evaluate_expression(if value {
      consequent_expr
    } else {
      alternate_expr
    });
    if condition.could_have_side_effects() {
      selected.set_side_effects(true);
    }
    selected
  } else {
    let consequent = parser.evaluate_expression(consequent_expr);
    let alternate = parser.evaluate_expression(alternate_expr);
    let mut result = BasicEvaluatedExpression::new();
    if consequent.is_conditional() {
      result.set_options(consequent.into_options());
    } else {
      result.set_options(Some(vec![consequent]));
    }
    if alternate.is_conditional() {
      if let Some(options) = alternate.into_options() {
        result.add_options(options);
      }
    } else {
      result.add_options(vec![alternate]);
    }
    result
  };
  result.set_range(span.real_lo(), span.real_hi());
  Some(result)
}
