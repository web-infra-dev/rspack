use swc_next_ecma_ast::SwitchStatement;

use crate::{
  parser_plugin::SwitchMatch, utils::eval::BasicEvaluatedExpression, visitors::JavascriptParser,
};

pub fn statement_switch<'p>(
  parser: &mut JavascriptParser<'p>,
  statement: SwitchStatement,
  discriminant: &BasicEvaluatedExpression<'p>,
) -> Option<SwitchMatch> {
  if !discriminant.is_compile_time_value() {
    return None;
  }
  let cases = statement.cases(parser.ast());
  let mut default_case = None;
  for (index, id) in cases.iter().enumerate() {
    let ast = parser.ast();
    let case = ast.get_node_in_sub_range(id);
    let Some(test) = case.test(ast) else {
      default_case = Some(index);
      continue;
    };
    let test = parser.evaluate_expression(test);
    if !test.is_compile_time_value() {
      return None;
    }
    if discriminant.compare_compile_time_value(&test) {
      return Some(SwitchMatch::Case(index));
    }
  }
  Some(default_case.map_or(SwitchMatch::NoMatch, SwitchMatch::Case))
}
