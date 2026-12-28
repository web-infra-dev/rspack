use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{ArgumentData, GetSpan, NewExpression};

use super::BasicEvaluatedExpression;
use crate::{
  parser_plugin::{evaluate_create_require_new_expression, is_create_require_specifier},
  utils::eval,
  visitors::JavascriptParser,
};

#[inline]
pub fn eval_new_expression<'parser>(
  parser: &mut JavascriptParser<'parser>,
  expression: NewExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = parser.ast();
  let callee = expression.callee(ast);
  let identifier = callee.as_identifier_reference(ast);
  let is_member = callee.as_member_expression(ast).is_some();
  let identifier_name = identifier.map(|identifier| ast.get_utf8(identifier.name(ast)));
  if parser.javascript_options.is_create_require_enabled() {
    if let Some(name) = identifier_name {
      if is_create_require_specifier(parser, name) {
        let evaluated = parser.call_hooks_name(name, |parser, for_name| {
          evaluate_create_require_new_expression(parser, for_name, Some(callee), expression)
        });
        if evaluated.is_some() {
          return evaluated;
        }
      }
    } else if is_member
      && let Some(evaluated) =
        evaluate_create_require_new_expression(parser, "", Some(callee), expression)
    {
      return Some(evaluated);
    }
  }
  let name = identifier_name?;
  if parser.in_with || name != "RegExp" || parser.get_variable_info("RegExp").is_some() {
    return None;
  }
  let ast = parser.ast();
  let arguments = expression.arguments(ast);
  let span = expression.span(ast);
  let Some(first) = ast.first(arguments) else {
    let mut result = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
    result.set_regexp(String::new(), String::new());
    return Some(result);
  };
  let ArgumentData::Expr(first) = ast.argument_data(first) else {
    return None;
  };
  let second = ast
    .second(arguments)
    .map(|second| ast.argument_data(second));
  let regexp = parser.evaluate_expression(first).as_string()?;
  let flags = if let Some(second) = second {
    let ArgumentData::Expr(second) = second else {
      return None;
    };
    let flags = parser.evaluate_expression(second).as_string()?;
    eval::is_valid_reg_exp_flags(&flags).then_some(flags)?
  } else {
    String::new()
  };
  let mut result = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
  result.set_regexp(regexp, flags);
  Some(result)
}
