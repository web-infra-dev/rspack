use rspack_util::SpanExt;
use swc_next_ecma_ast::{ArgumentData, ArrayExpression, GetSpan};

use super::BasicEvaluatedExpression;
use crate::visitors::JavascriptParser;

#[inline]
pub fn eval_array_expression<'parser>(
  parser: &mut JavascriptParser<'parser>,
  expression: ArrayExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = parser.ast();
  let elements = expression.elements(ast);
  let span = expression.span(ast);
  let mut items = Vec::with_capacity(elements.len());
  for id in elements.iter() {
    let ast = parser.ast();
    let element = ast.get_node_in_sub_range(id)?;
    let ArgumentData::Expr(element) = ast.argument_data(element) else {
      return None;
    };
    items.push(parser.evaluate_expression(element));
  }
  let mut result = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
  result.set_items(items);
  Some(result)
}
