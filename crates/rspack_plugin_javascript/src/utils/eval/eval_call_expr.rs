use swc_next_ecma_ast::{CallExpression, PropertyKeyData};

use super::BasicEvaluatedExpression;
use crate::{
  parser_plugin::{JavascriptParserPlugin, is_create_require_namespace_member},
  visitors::{JavascriptParser, VariableInfoFlags},
};

#[inline]
pub fn eval_call_expression<'parser>(
  parser: &mut JavascriptParser<'parser>,
  expression: CallExpression,
) -> Option<BasicEvaluatedExpression<'parser>> {
  let ast = parser.ast();
  let drive = parser.plugin_drive();
  let callee = expression.callee(ast);
  if let Some(identifier) = callee.as_identifier_reference(ast) {
    return parser.call_hooks_for_identifier(
      identifier,
      VariableInfoFlags::FREE,
      |parser, for_name| drive.evaluate_call_expression(parser, for_name, expression),
    );
  }
  if let Some(member) = callee.as_member_expression(ast)
    && let PropertyKeyData::IdentifierName(identifier) = ast.property_key_data(member.property(ast))
  {
    let object = member.object(ast);
    let name = ast.get_utf8(identifier.name(ast));
    let parameter = parser.evaluate_expression(object);
    return drive.evaluate_call_expression_member(parser, name, expression, &parameter);
  }
  if parser.javascript_options.is_create_require_enabled()
    && is_create_require_namespace_member(parser, callee)
  {
    return drive.evaluate_call_expression(parser, "", expression);
  }
  None
}
