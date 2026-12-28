use rspack_core::{
  BoxDependency, ContextMode, ContextOptions, DependencyCategory, try_convert_str_to_context_mode,
};
use rspack_error::Error;
use rspack_regex::RspackRegex;
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{CallExpression, GetSpan};

use super::JavascriptParserPlugin;
use crate::{
  dependency::RequireContextDependency,
  visitors::{
    JavascriptParser, clean_regexp_in_context_module, create_traceable_error,
    default_context_reg_exp,
  },
};

pub struct RequireContextDependencyParserPlugin;

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for RequireContextDependencyParserPlugin {
  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name != "require.context" {
      return None;
    }
    let ast = parser.ast();
    let arguments = expr.arguments(ast);
    let expr_span = expr.span(ast);
    let arg = ast.first(arguments)?.as_expr(ast)?;
    let mode_arg = if arguments.len() == 4 {
      let mode_arg = arguments.get_node(ast, 3)?.as_expr(ast)?;
      Some((mode_arg, mode_arg.span(ast)))
    } else {
      None
    };
    let reg_exp_arg = if arguments.len() >= 3 {
      let argument = arguments.get_node(ast, 2)?.as_expr(ast)?;
      Some((argument, argument.span(ast)))
    } else {
      None
    };
    let recursive_arg = if arguments.len() >= 2 {
      Some(ast.second(arguments)?.as_expr(ast)?)
    } else {
      None
    };

    let request_expr = parser.evaluate_expression(arg);
    if !request_expr.is_string() {
      return None;
    }

    let mode = if let Some((mode_arg, mode_arg_span)) = mode_arg {
      let mode_expr = parser.evaluate_expression(mode_arg);
      if !mode_expr.is_string() {
        // FIXME: return `None` in webpack
        ContextMode::Sync
      } else if let Some(mode_expr) = try_convert_str_to_context_mode(mode_expr.string()) {
        mode_expr
      } else {
        // Align with webpack, which throws an `Unsupported mode` error during
        // code generation when an unknown context mode is used.
        let mut error: Error = create_traceable_error(
          "Unsupported mode".into(),
          format!(
            r#"`mode` expected "sync", "eager", "weak", "async-weak", "lazy" or "lazy-once", but received: "{}"."#,
            mode_expr.string()
          ),
          parser.source.to_string(),
          mode_arg_span.into(),
        );
        error.hide_stack = Some(true);
        parser.add_error(error.into());
        ContextMode::Sync
      }
    } else {
      ContextMode::Sync
    };

    let (reg_exp, reg_exp_span) = if let Some((argument, argument_span)) = reg_exp_arg {
      let reg_exp_expr = parser.evaluate_expression(argument);
      let reg_exp = if !reg_exp_expr.is_regexp() {
        // FIXME: return `None` in webpack
        default_context_reg_exp()
      } else {
        let (expr, flags) = reg_exp_expr.regexp();
        RspackRegex::with_flags(expr.as_str(), flags.as_str()).expect("reg should success")
      };
      (reg_exp, Some(argument_span.into()))
    } else {
      (default_context_reg_exp(), None)
    };

    let recursive = if let Some(recursive_arg) = recursive_arg {
      let recursive_expr = parser.evaluate_expression(recursive_arg);
      if !recursive_expr.is_bool() {
        // FIXME: return `None` in webpack
        true
      } else {
        recursive_expr.bool()
      }
    } else {
      true
    };

    let reg_exp = clean_regexp_in_context_module(reg_exp, reg_exp_span, parser);
    parser.add_dependency(BoxDependency::new(RequireContextDependency::new(
      ContextOptions {
        mode,
        recursive,
        pattern: reg_exp.into(),
        category: DependencyCategory::CommonJS,
        request: request_expr.string().to_owned(),
        start: expr_span.real_lo(),
        end: expr_span.real_hi(),
        ..Default::default()
      },
      expr_span.into(),
      parser.in_try,
    )));
    Some(true)
  }
}
