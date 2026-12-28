use std::borrow::Cow;

use rspack_error::{Error, Severity};
use serde_json::json;
use swc_next_ecma_ast::CloneInto;
use swc_next_ecma_parser::{FragmentContext, NoTokenParserConfig, Options, Parser};

use super::BasicEvaluatedExpression;
use crate::visitors::JavascriptParser;

#[inline]
pub fn eval_source<'parser>(
  parser: &mut JavascriptParser<'parser>,
  source: String,
  error_title: String,
) -> Option<BasicEvaluatedExpression<'parser>> {
  eval_source_with_warning(parser, source.into(), &error_title, |source| {
    (format!("failed to parse {}", json!(source)), None)
  })
}

pub(crate) fn eval_source_with_warning<'parser>(
  parser: &mut JavascriptParser<'parser>,
  source: Cow<'_, str>,
  title: &str,
  warning: impl FnOnce(&str) -> (String, Option<String>),
) -> Option<BasicEvaluatedExpression<'parser>> {
  // Parse into a reusable scratch arena and clone into the module AST so all
  // expression handles live in a single AST. Reset before evaluating so nested
  // eval calls can safely reuse the same scratch arena.
  let cloned = {
    let result = Parser::init(
      &parser.eval_allocator,
      source.as_ref(),
      Options {
        preserve_parens: false,
        ..Options::default()
      },
      NoTokenParserConfig,
    )
    .parse_expression_fragment(FragmentContext::TopLevel);
    match result {
      Ok(fragment) => {
        // SAFETY: `fragment` is freshly parsed and only read during `clone_into_ast`.
        let src = unsafe { fragment.ast() };
        Ok(
          fragment
            .root_expression()
            .clone_into_ast(src, &mut parser.ast),
        )
      }
      Err(diagnostics) => Err(
        diagnostics
          .first()
          .map_or_default(|diagnostic| diagnostic.span),
      ),
    }
  };
  parser.eval_allocator.reset();

  match cloned {
    Err(span) => {
      let (message, help) = warning(&source);
      let mut error = Error::from_string(
        Some(source.into_owned()),
        span.start as usize,
        span.end as usize,
        format!("{title} warning"),
        message,
      );
      error.severity = Severity::Warning;
      error.help = help;
      parser.add_warning(error.into());
      None
    }
    Ok(expression) => {
      Some(parser.with_fragment(true, |parser| parser.evaluate_expression(expression)))
    }
  }
}
