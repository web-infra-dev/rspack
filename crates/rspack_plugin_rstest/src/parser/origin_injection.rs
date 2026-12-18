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
    let ast = parser.ast.ast;
    let (require_ident, _) = call_member_identifiers(ast, call_expr)?;

    if parser
      .get_variable_info(ast.get_utf8(require_ident.name(ast)))
      .is_some()
    {
      return None;
    }

    let args = call_expr.arguments(ast);
    if !(1..=2).contains(&args.len()) {
      return None;
    }

    let first_arg = ast.first(args)?;
    if first_arg.is_spread_element(ast)
      || self.has_ignore_comment(parser, call_expr.span(ast), first_arg.span(ast))
    {
      return None;
    }

    if ast
      .second(args)
      .is_some_and(|arg| arg.is_spread_element(ast))
    {
      return None;
    }

    let resource_path = parser.resource_data.path()?;
    let origin_path = resource_path.as_str().to_string();

    let last_arg = ast
      .nodes(args)
      .next_back()
      .expect("args has at least one element");
    parser.add_presentational_dependency(Arc::new(RstestRequireResolveOriginDependency::new(
      call_expr.callee(ast).span(ast).into(),
      last_arg.span(ast).real_hi(),
      origin_path,
    )));

    // Returning `Some(true)` short-circuits the default walker for this call,
    // so preserve dependency collection for nested expressions in arguments.
    parser.walk_arguments(ast.nodes(args));
    Some(true)
  }

  pub(super) fn handle_dynamic_import_origin(
    &self,
    parser: &mut JavascriptParser<'_>,
    import_expr: ImportExpression,
    import_then: Option<CallExpression>,
  ) -> Option<bool> {
    self.config.dynamic_import_origin_callee.as_ref()?;

    let ast = parser.ast.ast;
    let import_span = import_expr.span(ast);

    // Only handle the regular evaluation phase. `import.defer(...)` and
    // `import.source(...)` carry phase semantics that rstest's runtime
    // does not implement, and the default `ImportParserPlugin` enforces
    // the `experiments.deferImport` gate which we must not bypass.
    if import_expr.phase(ast).is_some() {
      return None;
    }

    // String-evaluable imports always fall through to `ImportParserPlugin`
    // regardless of `webpackIgnore`, so bail out before extracting magic
    // comments to avoid double comment parsing on static `import('./foo')`.
    let source = import_expr.source(ast);
    if matches!(ast.expr_data(source), ExprData::StringLiteral(_)) {
      return None;
    }

    let param = parser.evaluate_expression(source);
    if param.is_string() {
      return None;
    }

    // Mirror `ImportParserPlugin.import_call`'s `/* webpackIgnore: true */`
    // bailout so authors can opt out of rewriting on a per-call basis.
    let source_span = source.span(ast);
    let magic = try_extract_magic_comment(parser, import_span, source_span);
    if magic.get_ignore().unwrap_or_default() {
      return None;
    }

    let resource_path = parser.resource_data.path()?;
    let origin_path = resource_path.as_str().to_string();

    let options = import_expr.options(ast);
    let args_end = options.unwrap_or(source).span(ast).real_hi();
    let has_attributes = options.is_some();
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
    if let Some(import_then) = import_then {
      parser.walk_arguments(ast.nodes(import_then.arguments(ast)));
    }

    Some(true)
  }
}
