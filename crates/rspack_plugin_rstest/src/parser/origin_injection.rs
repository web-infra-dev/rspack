use std::sync::Arc;

use rspack_plugin_javascript::{try_extract_magic_comment, visitors::JavascriptParser};
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{CallExpression, ExprData, GetSpan, ImportExpression, Span};

use super::{RstestParserPlugin, call_member_identifiers};
use crate::dependency::{
  RstestDynamicImportOriginDependency, RstestRequireResolveOriginDependency,
};

impl RstestParserPlugin {
  fn has_ignore_comment(
    &self,
    parser: &mut JavascriptParser,
    error_span: Span,
    span: Span,
  ) -> bool {
    if !self.commonjs_magic_comments {
      return false;
    }

    try_extract_magic_comment(parser, error_span, span)
      .get_ignore()
      .unwrap_or_default()
  }

  pub(super) fn process_require_resolve_origin(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
  ) -> Option<bool> {
    let ast = parser.ast();
    let (require_ident, _) = call_member_identifiers(ast, call_expr)?;
    let require_name = ast.get_utf8(require_ident.name(ast));
    let args = call_expr.arguments(ast);
    if !(1..=2).contains(&args.len()) {
      return None;
    }
    let first_arg = ast.first(args)?;
    if first_arg.is_spread_element(ast)
      || ast
        .second(args)
        .is_some_and(|arg| arg.is_spread_element(ast))
    {
      return None;
    }
    let call_span = call_expr.span(ast);
    let first_arg_span = first_arg.span(ast);
    let callee_span = call_expr.callee(ast).span(ast);
    let last_arg_end = ast
      .nodes(args)
      .next_back()
      .expect("args has at least one element")
      .span(ast)
      .real_hi();

    if parser.get_variable_info(require_name).is_some()
      || self.has_ignore_comment(parser, call_span, first_arg_span)
    {
      return None;
    }

    let resource_path = parser.resource_data.path()?;
    let origin_path = resource_path.as_str().to_string();

    parser.add_presentational_dependency(Arc::new(RstestRequireResolveOriginDependency::new(
      callee_span.into(),
      last_arg_end,
      origin_path,
    )));

    // Returning `Some(true)` short-circuits the default walker for this call,
    // so preserve dependency collection for nested expressions in arguments.
    parser.walk_arguments(args);
    Some(true)
  }

  pub(super) fn handle_dynamic_import_origin(
    &self,
    parser: &mut JavascriptParser<'_>,
    import_expr: ImportExpression,
    import_then: Option<CallExpression>,
  ) -> Option<bool> {
    self.config.dynamic_import_origin_callee.as_ref()?;

    let ast = parser.ast();
    let import_span = import_expr.span(ast);

    // Only handle the regular evaluation phase. `import.defer(...)` and
    // `import.source(...)` carry phase semantics that rstest's runtime
    // does not implement, and the default `ImportParserPlugin` enforces
    // the `experiments.deferImport` gate which we must not bypass.
    if import_expr.phase(ast).is_some() {
      return None;
    }

    // Static string-literal `import('./foo')` always falls through to
    // `ImportParserPlugin` regardless of `webpackIgnore`, so bail out before
    // extracting magic comments to avoid double comment parsing.
    let source = import_expr.source(ast);
    if matches!(ast.expr_data(source), ExprData::StringLiteral(_)) {
      return None;
    }

    // Mirror `ImportParserPlugin.import_call`'s `/* webpackIgnore: true */`
    // bailout before evaluating arbitrary expressions.
    let source_span = source.span(ast);
    let options = import_expr.options(ast);
    let args_end = options.unwrap_or(source).span(ast).real_hi();
    let has_attributes = options.is_some();
    let import_then_args = import_then.map(|call| call.arguments(ast));
    let magic = try_extract_magic_comment(parser, import_span, source_span);
    if magic.get_ignore().unwrap_or_default() {
      return None;
    }

    let param = parser.evaluate_expression(source);
    if param.is_string() {
      return None;
    }

    let resource_path = parser.resource_data.path()?;
    let origin_path = resource_path.as_str().to_string();

    let import_keyword_span = Span::new(import_span.start, import_span.start + 6);

    parser.add_presentational_dependency(Arc::new(RstestDynamicImportOriginDependency::new(
      import_keyword_span.into(),
      args_end,
      has_attributes,
      origin_path,
    )));

    // Returning `Some(true)` short-circuits the parser's walk of this
    // `import()` node, so we must walk nested expressions ourselves — otherwise
    // `require(...)` or `import()` calls inside the specifier or the `.then`
    // callback get dropped from the dependency graph.
    parser.walk_expression(source);
    if let Some(options) = options {
      parser.walk_expression(options);
    }
    if let Some(import_then_args) = import_then_args {
      parser.walk_arguments(import_then_args);
    }

    Some(true)
  }
}
