use std::sync::Arc;

use rspack_core::ConstDependency;
use rspack_plugin_javascript::{
  utils::eval,
  visitors::{DestructuringAssignmentProperty, HookMemberExpression, JavascriptParser, expr_name},
};
use rspack_util::{SpanExt, json_stringify_str, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  CallExpression, ChainExpression, ExprData, GetSpan, PropertyKeyData, UnaryExpression,
};

use super::RstestParserPlugin;
use crate::dependency::NameType;

const IMPORT_META_DIRNAME: &str = "import.meta.dirname";
const IMPORT_META_FILENAME: &str = "import.meta.filename";
const IMPORT_META_RSTEST: &str = "import.meta.rstest";

impl RstestParserPlugin {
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
        .map_or_default(|p| p.to_string());
      json_stringify_str(&resource_path)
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
      let ast = parser.ast.ast;
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        call_expr.callee(ast).span(ast).into(),
        expression.into(),
      )));
      parser.walk_arguments(ast.nodes(call_expr.arguments(ast)));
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
    let span = expr.span(parser.ast.ast);
    if for_name == expr_name::IMPORT_META_RESOLVE
      && self.import_meta_resolve_expression(parser).is_some()
    {
      return Some(eval::BasicEvaluatedExpression::with_range(
        span.real_lo(),
        span.real_hi(),
      ));
    }
    if for_name == IMPORT_META_RSTEST && self.import_meta_rstest_expression(parser).is_some() {
      return Some(eval::BasicEvaluatedExpression::with_range(
        span.real_lo(),
        span.real_hi(),
      ));
    }

    if self.config.import_meta_path_name
      && matches!(for_name, IMPORT_META_DIRNAME | IMPORT_META_FILENAME)
    {
      return Some(eval::evaluate_to_string(
        "string".to_string(),
        span.real_lo(),
        span.real_hi(),
      ));
    }

    None
  }

  pub(super) fn handle_import_meta_evaluate_identifier<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    if for_name == expr_name::IMPORT_META_RESOLVE
      && self.import_meta_resolve_expression(parser).is_some()
    {
      return Some(eval::evaluate_to_identifier(
        expr_name::IMPORT_META_RESOLVE.into(),
        expr_name::IMPORT_META_RESOLVE.into(),
        Some(true),
        start,
        end,
      ));
    }
    if for_name == IMPORT_META_RSTEST && self.import_meta_rstest_expression(parser).is_some() {
      return Some(eval::BasicEvaluatedExpression::with_range(start, end));
    }
    None
  }

  pub(super) fn handle_import_meta_path_evaluate_identifier<'p>(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    start: u32,
    end: u32,
  ) -> Option<eval::BasicEvaluatedExpression<'p>> {
    if !self.config.import_meta_path_name {
      return None;
    }

    let name_type = match for_name {
      IMPORT_META_DIRNAME => NameType::DirName,
      IMPORT_META_FILENAME => NameType::FileName,
      _ => return None,
    };
    Some(eval::evaluate_to_string(
      self.process_import_meta(parser, name_type),
      start,
      end,
    ))
  }

  pub(super) fn handle_import_meta_typeof(
    &self,
    parser: &mut JavascriptParser<'_>,
    unary_expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name == expr_name::IMPORT_META_RESOLVE
      && let Some(expression) = self.import_meta_resolve_expression(parser)
    {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        unary_expr.span(parser.ast.ast).into(),
        format!("typeof {expression}").into(),
      )));
      return Some(true);
    }
    if for_name == IMPORT_META_RSTEST
      && let Some(expression) = self.import_meta_rstest_expression(parser)
    {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        unary_expr.span(parser.ast.ast).into(),
        format!("typeof ({expression})").into(),
      )));
      return Some(true);
    }

    if self.config.import_meta_path_name
      && (for_name == IMPORT_META_DIRNAME || for_name == IMPORT_META_FILENAME)
    {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        unary_expr.span(parser.ast.ast).into(),
        "'string'".into(),
      )));
      return Some(true);
    }

    None
  }

  pub(super) fn handle_import_meta_member(
    &self,
    parser: &mut JavascriptParser<'_>,
    member_expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name == expr_name::IMPORT_META_RESOLVE
      && let Some(expression) = self.import_meta_resolve_expression(parser)
    {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        member_expr.span(parser.ast.ast).into(),
        expression.into(),
      )));
      return Some(true);
    }
    if for_name == IMPORT_META_RSTEST
      && let Some(expression) = self.import_meta_rstest_expression(parser)
    {
      // TODO: Replace this Rstest-specific parser rewrite with
      // DefinePlugin.runtimeValue once Rspack supports the webpack API.
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        member_expr.span(parser.ast.ast).into(),
        expression.into(),
      )));
      return Some(true);
    }

    if !self.config.import_meta_path_name {
      return None;
    }

    let name_type = match for_name {
      IMPORT_META_DIRNAME => NameType::DirName,
      IMPORT_META_FILENAME => NameType::FileName,
      _ => return None,
    };
    let result = self.process_import_meta(parser, name_type);
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      member_expr.span(parser.ast.ast).into(),
      result.into(),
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

    let ast = parser.ast.ast;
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
