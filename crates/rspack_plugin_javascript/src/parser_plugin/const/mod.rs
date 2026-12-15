use std::sync::Arc;

mod if_stmt;
pub(crate) use if_stmt::{replace_dead_branch, replace_unreachable_statement};
use rspack_core::{CachedConstDependency, ConstDependency};
use swc_next_ecma_ast::{
  ConditionalExpression, Expr, GetSpan, IfStatement, LogicalExpression, LogicalOperator, Span,
};

use super::JavascriptParserPlugin;
use crate::{utils::eval::evaluate_to_string, visitors::JavascriptParser};

pub struct ConstPlugin;

const RESOURCE_FRAGMENT: &str = "__resourceFragment";
const RESOURCE_QUERY: &str = "__resourceQuery";

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ConstPlugin {
  fn expression_logical_operator(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: LogicalExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let branch = parser.logical_branch(expr)?;
    if branch.replace_left {
      let replacement = match expr.operator(ast) {
        LogicalOperator::NullishCoalescing => " null",
        LogicalOperator::And if branch.keep_right => " true",
        LogicalOperator::Or if !branch.keep_right => " true",
        _ => " false",
      };
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        expr.left(ast).span(ast).into(),
        replacement.into(),
      )));
    } else {
      parser.walk_expression(expr.left(ast));
    }
    if !branch.keep_right {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        expr.right(ast).span(ast).into(),
        "0".into(),
      )));
    }
    Some(branch.keep_right)
  }

  fn expression_conditional_operation(
    &self,
    parser: &mut JavascriptParser<'p>,
    expression: ConditionalExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let result = fold_test(parser, expression.test(ast), true)?;
    let dead = if result {
      expression.alternate(ast)
    } else {
      expression.consequent(ast)
    };
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      dead.span(ast).into(),
      "0".into(),
    )));
    Some(result)
  }

  fn statement_if(&self, parser: &mut JavascriptParser<'p>, expr: IfStatement) -> Option<bool> {
    let ast = parser.ast.ast;
    let result = fold_test(parser, expr.test(ast), false)?;
    if result {
      if let Some(dead) = expr.alternate(ast) {
        replace_dead_branch(parser, dead);
      }
    } else {
      replace_dead_branch(parser, expr.consequent(ast));
    }
    Some(result)
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    match for_name {
      RESOURCE_FRAGMENT => {
        let resource_fragment = parser.resource_data.fragment().unwrap_or("");
        parser.add_presentational_dependency(Arc::new(CachedConstDependency::new(
          span.into(),
          "__resourceFragment".into(),
          rspack_util::json_stringify_str(resource_fragment).into(),
        )));
        Some(true)
      }
      RESOURCE_QUERY => {
        let resource_query = parser.resource_data.query().unwrap_or("");
        parser.add_presentational_dependency(Arc::new(CachedConstDependency::new(
          span.into(),
          "__resourceQuery".into(),
          rspack_util::json_stringify_str(resource_query).into(),
        )));
        Some(true)
      }
      _ => None,
    }
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<crate::utils::eval::BasicEvaluatedExpression<'p>> {
    match for_name {
      RESOURCE_QUERY => Some(evaluate_to_string(
        parser
          .resource_data
          .query()
          .map_or_default(ToOwned::to_owned),
        start,
        end,
      )),
      RESOURCE_FRAGMENT => Some(evaluate_to_string(
        parser
          .resource_data
          .fragment()
          .map_or_default(ToOwned::to_owned),
        start,
        end,
      )),
      _ => None,
    }
  }
}

fn fold_test(parser: &mut JavascriptParser, test: Expr, leading_space: bool) -> Option<bool> {
  let value = if let Some(value) = parser.known_condition(test) {
    value
  } else {
    let evaluated = parser.evaluate_expression(test);
    let value = evaluated.as_bool()?;
    if evaluated.could_have_side_effects() {
      parser.walk_expression(test);
      return Some(value);
    }
    value
  };
  let code = match (leading_space, value) {
    (true, true) => " true",
    (true, false) => " false",
    (false, true) => "true",
    (false, false) => "false",
  };
  parser.add_presentational_dependency(Arc::new(ConstDependency::new(
    test.span(parser.ast.ast).into(),
    code.into(),
  )));
  Some(value)
}
