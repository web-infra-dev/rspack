use std::sync::Arc;

use rspack_core::ConstDependency;
use rspack_plugin_javascript::{
  utils::eval,
  visitors::{DestructuringAssignmentProperty, HookMemberExpression, JavascriptParser, expr_name},
};
use rspack_util::{SpanExt, json_stringify_str};
use swc_next_ecma_ast::{
  CallExpression, ChainExpression, ExprData, GetSpan, PropertyKeyData, UnaryExpression,
};

use super::RstestParserPlugin;
use crate::dependency::NameType;

const IMPORT_META_PREFIX: &str = "import.meta.";

impl RstestParserPlugin {
  #[inline]
  fn has_import_meta_rstest(&self, parser: &JavascriptParser) -> bool {
    self.config.inject_import_meta_rstest_origin && parser.resource_data.path().is_some()
  }

  #[inline]
  fn has_import_meta_resolve(&self, parser: &JavascriptParser) -> bool {
    self.import_meta_resolve_factory().is_some() && parser.resource_data.path().is_some()
  }
  fn import_meta_rstest_expression(&self, parser: &JavascriptParser) -> Option<String> {
    if !self.config.inject_import_meta_rstest_origin {
      return None;
    }
    let resource_path = parser.resource_data.path()?;
    Some(format!(
      "globalThis['@rstest/core/import-meta']?.({})",
      json_stringify_str(resource_path.as_str())
    ))
  }

  fn import_meta_resolve_expression(&self, parser: &JavascriptParser) -> Option<String> {
    let factory = self.import_meta_resolve_factory()?;
    let resource_path = parser.resource_data.path()?;
    Some(format!(
      "{}({})",
      factory,
      json_stringify_str(resource_path.as_str())
    ))
  }

  fn process_import_meta(&self, parser: &mut JavascriptParser, r#type: NameType) -> String {
    if r#type == NameType::FileName {
      if let Some(resource_path) = parser.resource_data.path() {
        json_stringify_str(resource_path.as_str())
      } else {
        "''".to_string()
      }
    } else {
      let resource_path = parser
        .resource_data
        .path()
        .and_then(|p| p.parent())
        .map_or("", |p| p.as_str());
      json_stringify_str(resource_path)
    }
  }

  pub(super) fn handle_import_meta_call(
    &self,
    parser: &mut JavascriptParser<'_>,
    call_expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name == expr_name::IMPORT_META_RESOLVE
      && let Some(expression) = self.import_meta_resolve_expression(parser)
    {
      let ast = parser.ast();
      let callee_span = call_expr.callee(ast).span(ast);
      let arguments = call_expr.arguments(ast);
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        callee_span.into(),
        expression.into(),
      )));
      parser.walk_arguments(arguments);
      return Some(true);
    }
    None
  }

  pub(super) fn handle_import_meta_evaluate_typeof<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    let prop = for_name.strip_prefix(IMPORT_META_PREFIX)?;
    let span = expr.span(parser.ast());
    match prop {
      "resolve" if self.has_import_meta_resolve(parser) => Some(
        eval::BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi()),
      ),
      "rstest" if self.has_import_meta_rstest(parser) => Some(
        eval::BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi()),
      ),
      "dirname" | "filename" if self.config.import_meta_path_name => Some(
        eval::evaluate_to_string("string".to_string(), span.real_lo(), span.real_hi()),
      ),
      _ => None,
    }
  }

  pub(super) fn handle_import_meta_evaluate_identifier<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    let prop = for_name.strip_prefix(IMPORT_META_PREFIX)?;
    match prop {
      "resolve" if self.has_import_meta_resolve(parser) => Some(eval::evaluate_to_identifier(
        expr_name::IMPORT_META_RESOLVE.into(),
        expr_name::IMPORT_META_RESOLVE.into(),
        Some(true),
        start,
        end,
      )),
      "rstest" if self.has_import_meta_rstest(parser) => {
        Some(eval::BasicEvaluatedExpression::with_range(start, end))
      }
      "dirname" if self.config.import_meta_path_name => Some(eval::evaluate_to_string(
        self.process_import_meta(parser, NameType::DirName),
        start,
        end,
      )),
      "filename" if self.config.import_meta_path_name => Some(eval::evaluate_to_string(
        self.process_import_meta(parser, NameType::FileName),
        start,
        end,
      )),
      _ => None,
    }
  }

  pub(super) fn handle_import_meta_typeof(
    &self,
    parser: &mut JavascriptParser<'_>,
    unary_expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    let prop = for_name.strip_prefix(IMPORT_META_PREFIX)?;
    let replacement = match prop {
      "resolve" => format!("typeof {}", self.import_meta_resolve_expression(parser)?),
      "rstest" => format!("typeof ({})", self.import_meta_rstest_expression(parser)?),
      "dirname" | "filename" if self.config.import_meta_path_name => "'string'".to_string(),
      _ => return None,
    };
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      unary_expr.span(parser.ast()).into(),
      replacement.into(),
    )));
    Some(true)
  }

  pub(super) fn handle_import_meta_member(
    &self,
    parser: &mut JavascriptParser<'_>,
    member_expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    let prop = for_name.strip_prefix(IMPORT_META_PREFIX)?;
    let replacement = match prop {
      "resolve" => self.import_meta_resolve_expression(parser)?,
      // TODO: Replace this Rstest-specific parser rewrite with
      // DefinePlugin.runtimeValue once Rspack supports the webpack API.
      "rstest" => self.import_meta_rstest_expression(parser)?,
      "dirname" if self.config.import_meta_path_name => {
        self.process_import_meta(parser, NameType::DirName)
      }
      "filename" if self.config.import_meta_path_name => {
        self.process_import_meta(parser, NameType::FileName)
      }
      _ => return None,
    };
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      member_expr.span(parser.ast()).into(),
      replacement.into(),
    )));
    Some(true)
  }

  pub(super) fn handle_import_meta_destructuring(
    &self,
    parser: &mut JavascriptParser<'_>,
    property: &DestructuringAssignmentProperty,
  ) -> Option<String> {
    match property.id.as_str() {
      "resolve" => self
        .import_meta_resolve_expression(parser)
        .map(|expression| format!("resolve: {expression}")),
      "rstest" => self
        .import_meta_rstest_expression(parser)
        .map(|expression| format!("rstest: {expression}")),
      "dirname" if self.config.import_meta_path_name => Some(format!(
        "dirname: {}",
        self.process_import_meta(parser, NameType::DirName)
      )),
      "filename" if self.config.import_meta_path_name => Some(format!(
        "filename: {}",
        self.process_import_meta(parser, NameType::FileName)
      )),
      _ => None,
    }
  }

  pub(super) fn handle_import_meta_optional_chaining(
    &self,
    parser: &mut JavascriptParser<'_>,
    expr: ChainExpression,
  ) -> Option<bool> {
    if !self.config.inject_import_meta_rstest_origin {
      return None;
    }

    let ast = parser.ast();
    let member = match ast.expr_data(expr.expression(ast)) {
      ExprData::CallExpression(call) if call.optional(ast) => {
        let ExprData::MemberExpression(member) = ast.expr_data(call.callee(ast)) else {
          return None;
        };
        member
      }
      ExprData::MemberExpression(optional_member) if optional_member.optional(ast) => {
        let ExprData::MemberExpression(member) = ast.expr_data(optional_member.object(ast)) else {
          return None;
        };
        member
      }
      _ => return None,
    };

    let ExprData::MetaProperty(meta) = ast.expr_data(member.object(ast)) else {
      return None;
    };
    let PropertyKeyData::IdentifierName(property) = ast.property_key_data(member.property(ast))
    else {
      return None;
    };
    if ast.get_utf8(meta.meta(ast).name(ast)) != "import"
      || ast.get_utf8(meta.property(ast).name(ast)) != "meta"
      || ast.get_utf8(property.name(ast)) != "rstest"
    {
      return None;
    }

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      expr.span(ast).into(),
      "undefined".into(),
    )));
    Some(true)
  }
}
