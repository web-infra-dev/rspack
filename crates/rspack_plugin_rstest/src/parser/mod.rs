mod import_meta;
mod mock;
mod origin_injection;

use std::sync::{Arc, Mutex};

use rspack_intern::Atom;
use rspack_plugin_javascript::{
  JavascriptParserPlugin,
  utils::eval,
  visitors::{
    DestructuringAssignmentProperty, ExpressionExpressionInfo, HookMemberExpression,
    JavascriptParser, create_traceable_error, expr_name,
  },
};
use rustc_hash::FxHashSet;
use swc_next_ecma_ast::{
  Ast, CallExpression, ChainExpression, Expr, ExprData, GetSpan, IdentifierName,
  IdentifierReference, ImportDeclaration, ImportExpression, PropertyKeyData, Span, Stmt,
  UnaryExpression, VariableDeclaration, VariableDeclarator,
};

use crate::{
  dependency::{ModulePathNameDependency, NameType},
  options::ResolvedRstestConfig,
};

pub(super) fn string_literal_value(ast: &Ast<'_>, expr: Expr) -> Option<String> {
  let ExprData::StringLiteral(literal) = ast.expr_data(expr) else {
    return None;
  };
  Some(
    ast
      .get_wtf8(literal.value(ast))
      .to_string_lossy()
      .into_owned(),
  )
}

pub(super) fn call_member_identifiers(
  ast: &Ast<'_>,
  call: CallExpression,
) -> Option<(IdentifierReference, IdentifierName)> {
  let ExprData::MemberExpression(member) = ast.expr_data(call.callee(ast)) else {
    return None;
  };
  let ExprData::IdentifierReference(object) = ast.expr_data(member.object(ast)) else {
    return None;
  };
  let PropertyKeyData::IdentifierName(property) = ast.property_key_data(member.property(ast))
  else {
    return None;
  };
  Some((object, property))
}

pub(super) fn is_literal(ast: &Ast<'_>, expr: Expr) -> bool {
  matches!(
    ast.expr_data(expr),
    ExprData::StringLiteral(_)
      | ExprData::NumericLiteral(_)
      | ExprData::BigIntLiteral(_)
      | ExprData::BooleanLiteral(_)
      | ExprData::NullLiteral(_)
      | ExprData::RegExpLiteral(_)
  )
}

pub(super) fn add_invalid_call_error(
  parser: &mut JavascriptParser,
  message: impl Into<String>,
  span: Span,
) {
  parser.add_error(
    create_traceable_error(
      "Invalid function call".into(),
      message.into(),
      parser.source().to_string(),
      span.into(),
    )
    .into(),
  );
}

#[derive(Debug)]
pub(crate) struct RstestParserPlugin {
  pub(super) config: Arc<ResolvedRstestConfig>,
  /// Per-module `parser.importMetaResolve: true` disables the rstest runtime
  /// factory override so Rspack's built-in resolution runs instead.
  import_meta_resolve_disabled: bool,
  /// Whether to respect `/* webpackIgnore: true */` in CommonJS calls.
  pub(super) commonjs_magic_comments: bool,
  /// Hoisted source spans recorded while walking the current module, used to
  /// reject nested hoisted API calls (e.g. `rs.mock` inside `rs.hoisted`).
  hoisted_ranges: Mutex<Vec<mock::HoistedRange>>,
  /// Spans of mock/hoisted API calls already handled by `statement` or
  /// `declarator`, so `call_member_chain` handles only unhandled
  /// expression-position calls.
  handled_statement_calls: Mutex<FxHashSet<Span>>,
}

impl RstestParserPlugin {
  pub(crate) fn new(
    config: Arc<ResolvedRstestConfig>,
    import_meta_resolve_disabled: bool,
    commonjs_magic_comments: bool,
  ) -> Self {
    Self {
      config,
      import_meta_resolve_disabled,
      commonjs_magic_comments,
      hoisted_ranges: Mutex::new(Vec::new()),
      handled_statement_calls: Mutex::new(FxHashSet::default()),
    }
  }

  pub(super) fn import_meta_resolve_factory(&self) -> Option<&str> {
    if self.import_meta_resolve_disabled {
      None
    } else {
      self.config.import_meta_resolve_factory.as_deref()
    }
  }
}

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for RstestParserPlugin {
  fn pre_declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    self.handle_pre_declarator(parser, declarator, declaration)
  }

  fn import_specifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    _statement: ImportDeclaration,
    source: &Atom,
    export_name: Option<&Atom>,
    identifier_name: &Atom,
    _identifier: swc_next_ecma_ast::BindingIdentifier,
  ) -> Option<bool> {
    self.tag_esm_api_import(parser, source, export_name, identifier_name);
    None
  }

  fn declarator(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: VariableDeclarator,
    stmt: VariableDeclaration,
  ) -> Option<bool> {
    self.handle_declarator(parser, expr, stmt)
  }

  fn statement(&self, parser: &mut JavascriptParser<'p>, stmt: Stmt) -> Option<bool> {
    if !self.config.hoist_mock_module {
      return None;
    }

    let ast = parser.ast();
    let expr_stmt = stmt.as_expression_statement(ast)?;
    let ExprData::CallExpression(call_expr) = ast.expr_data(expr_stmt.expression(ast)) else {
      return None;
    };
    let (obj_ident, prop_ident) = call_member_identifiers(ast, call_expr)?;
    let call_span = call_expr.span(ast);
    let result = self.handle_rstest_method_call(parser, call_expr, obj_ident, prop_ident);
    if result == Some(false) {
      self.mark_handled_statement_call(call_span);
    }
    result
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if let Some(res) = self.handle_import_meta_call(parser, call_expr, for_name) {
      return Some(res);
    }
    if self.config.require_resolve_origin_callee.is_some() && for_name == expr_name::REQUIRE_RESOLVE
    {
      return self.process_require_resolve_origin(parser, call_expr);
    }

    None
  }

  fn import_call(
    &self,
    parser: &mut JavascriptParser<'p>,
    import_expr: ImportExpression,
    import_then: Option<CallExpression>,
    _members: Option<(&[Atom], bool)>,
  ) -> Option<bool> {
    if self.is_mock_first_arg_import_call(parser, import_expr) {
      return Some(true);
    }
    self.handle_dynamic_import_origin(parser, import_expr, import_then)
  }

  fn call_member_chain(
    &self,
    parser: &mut JavascriptParser<'p>,
    call_expr: CallExpression,
    for_name: &str,
    members: &[Atom],
    _members_optionals: &[bool],
    _member_ranges: &[Span],
  ) -> Option<bool> {
    self.handle_call_member_chain(parser, call_expr, for_name, members)
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    _span: Span,
    for_name: &str,
  ) -> Option<bool> {
    if !self.config.module_path_name {
      return None;
    }

    let name_type = match for_name {
      "__dirname" => NameType::DirName,
      "__filename" => NameType::FileName,
      _ => return None,
    };

    parser.add_presentational_dependency(Arc::new(ModulePathNameDependency::new(name_type)));
    Some(true)
  }

  fn evaluate_typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    self.handle_import_meta_evaluate_typeof(parser, expr, for_name)
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    if let Some(res) = self.handle_import_meta_evaluate_identifier(parser, for_name, start, end) {
      return Some(res);
    }
    if self.config.require_resolve_origin_callee.is_some() && for_name == expr_name::REQUIRE_RESOLVE
    {
      return Some(eval::evaluate_to_identifier(
        expr_name::REQUIRE_RESOLVE.into(),
        expr_name::REQUIRE_RESOLVE.into(),
        Some(true),
        start,
        end,
      ));
    }
    None
  }

  fn r#typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    unary_expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    self.handle_import_meta_typeof(parser, unary_expr, for_name)
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    member_expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    self.handle_import_meta_member(parser, member_expr, for_name)
  }

  fn import_meta_property_in_destructuring(
    &self,
    parser: &mut JavascriptParser<'p>,
    property: &DestructuringAssignmentProperty,
  ) -> Option<String> {
    self.handle_import_meta_destructuring(parser, property)
  }

  fn optional_chaining(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ChainExpression,
  ) -> Option<bool> {
    self.handle_import_meta_optional_chaining(parser, expr)
  }
}
