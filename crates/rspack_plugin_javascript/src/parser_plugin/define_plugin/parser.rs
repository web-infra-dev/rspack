use std::{
  borrow::Cow,
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
};

use rspack_core::{BuildInfo, ValueCacheVersions};
use rspack_util::SpanExt;
use swc_next_ecma_ast::{Expr, GetSpan, Program, Span, UnaryExpression};

use super::{
  VALUE_DEP_MAIN,
  utils::{code_to_string, replace_define},
  walk_data::{DefineRecord, DefineTable},
};
use crate::{
  JavascriptParserPlugin,
  utils::eval::{BasicEvaluatedExpression, evaluate_to_string},
  visitors::{AllowedMemberTypes, HookMemberExpression, JavascriptParser, MemberExpressionInfo},
};

pub struct DefineParserPlugin {
  evaluating_identifier: AtomicBool,
  evaluating_typeof: AtomicBool,
  definitions: Arc<DefineTable>,
}

impl DefineParserPlugin {
  pub(crate) fn track_keys(build_info: &mut BuildInfo, value_cache_versions: &ValueCacheVersions) {
    // Track the key set even when this module did not use any existing definition.
    let value = value_cache_versions
      .get(VALUE_DEP_MAIN)
      .expect("DefinePlugin should register its key hash");
    if build_info.value_dependencies.get(VALUE_DEP_MAIN) != Some(value) {
      build_info
        .value_dependencies
        .insert(VALUE_DEP_MAIN.to_string(), value.clone());
    }
  }

  pub fn new(definitions: Arc<DefineTable>) -> Self {
    Self {
      evaluating_identifier: AtomicBool::new(false),
      evaluating_typeof: AtomicBool::new(false),
      definitions,
    }
  }
}

impl DefineTable {
  pub(super) fn add_value_dependency(&self, build_info: &mut BuildInfo, name: &str) {
    if let Some(entry) = self.cache_entries.get(name) {
      let dependencies = &mut build_info.value_dependencies;
      if dependencies.get(&entry.key) != Some(&entry.value) {
        dependencies.insert(entry.key.clone(), entry.value.clone());
      }
    }
  }

  fn typeof_definition(&self, for_name: &str) -> Option<(&DefineRecord, bool)> {
    // A definition for `typeof x` already supplies the result of the operator.
    if let Some(record) = self.expressions.get(for_name) {
      return Some((record, true));
    }
    self
      .typeof_expressions
      .get(for_name)
      .map(|record| (record, false))
  }
}

impl DefineParserPlugin {
  fn replace_expression(
    &self,
    parser: &mut JavascriptParser,
    span: Span,
    name: &str,
  ) -> Option<bool> {
    let value = self
      .definitions
      .expressions
      .get(name)
      .map(|record| &record.code)
      .or_else(|| self.definitions.objects.get(name))?;
    self
      .definitions
      .add_value_dependency(parser.build_info, name);
    let properties = if value.is_object() {
      parser.destructuring_assignment_properties.get(&span)
    } else {
      None
    };
    let code = code_to_string(value, Some(!parser.is_asi_position(span.start)), properties);
    replace_define(parser, code, name, span);
    Some(true)
  }
}

#[rspack_macros::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for DefineParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, _ast: Program) -> Option<bool> {
    Self::track_keys(parser.build_info, parser.value_cache_versions);
    None
  }

  fn can_rename(&self, parser: &mut JavascriptParser<'p>, name: &str) -> Option<bool> {
    if let Some(root) = self.definitions.rename_roots.get(name) {
      self
        .definitions
        .add_value_dependency(parser.build_info, name);
      if let Some(root) = root
        && let Some(info) = parser.get_variable_info(root.as_ref())
        && !info.is_free()
      {
        return Some(false);
      }
      return Some(true);
    }
    None
  }

  fn evaluate_typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if let Some((record, wrap_typeof)) = self.definitions.typeof_definition(for_name) {
      // Avoid endless recursion, for example: new DefinePlugin({ "typeof a": "typeof a" })
      if self.evaluating_typeof.swap(true, Ordering::Acquire) {
        return None;
      }
      self
        .definitions
        .add_value_dependency(parser.build_info, &record.name);
      let span = expr.span(parser.ast.ast);
      let evaluated = record.evaluate(parser, wrap_typeof, span.real_lo(), span.real_hi());
      self.evaluating_typeof.store(false, Ordering::Release);
      return evaluated;
    }
    if self.definitions.objects.contains_key(for_name) {
      self
        .definitions
        .add_value_dependency(parser.build_info, for_name);
      return Some(evaluate_to_string(
        "object",
        expr.span(parser.ast.ast).real_lo(),
        expr.span(parser.ast.ast).real_hi(),
      ));
    }
    None
  }

  fn evaluate_identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    for_name: &str,
    _member_expr_info: Option<&crate::visitors::ExpressionExpressionInfo>,
    start: u32,
    end: u32,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    if let Some(record) = self.definitions.expressions.get(for_name) {
      // Avoid endless recursion, for example: new DefinePlugin({ "a": "a" })
      if self.evaluating_identifier.swap(true, Ordering::Acquire) {
        return None;
      }
      self
        .definitions
        .add_value_dependency(parser.build_info, for_name);
      let evaluated = record.evaluate(parser, false, start, end);
      self.evaluating_identifier.store(false, Ordering::Release);
      return evaluated;
    }
    if self.definitions.objects.contains_key(for_name) {
      self
        .definitions
        .add_value_dependency(parser.build_info, for_name);
      let mut evaluated = BasicEvaluatedExpression::with_range(start, end);
      evaluated.set_truthy();
      evaluated.set_side_effects(false);
      return Some(evaluated);
    }
    None
  }

  fn r#typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    let span = expr.span(parser.ast.ast);
    let code = if let Some((record, wrap_typeof)) = self.definitions.typeof_definition(for_name) {
      self
        .definitions
        .add_value_dependency(parser.build_info, &record.name);
      let evaluated = record.evaluate(parser, wrap_typeof, span.real_lo(), span.real_hi())?;
      if !evaluated.is_string() {
        return None;
      }
      Cow::Owned(serde_json::json!(evaluated.string()).to_string())
    } else if self.definitions.objects.contains_key(for_name) {
      self
        .definitions
        .add_value_dependency(parser.build_info, for_name);
      Cow::Borrowed(r#""object""#)
    } else {
      return None;
    };
    debug_assert!(!parser.in_short_hand);
    replace_define(parser, code, for_name, span);
    Some(true)
  }

  fn can_collect_destructuring_assignment_properties(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: Expr,
  ) -> Option<bool> {
    if let MemberExpressionInfo::Expression(info) =
      parser.get_member_expression_info_from_expr(expr, AllowedMemberTypes::Expression)?
      && (self
        .definitions
        .expressions
        .contains_key(info.name.as_str())
        || self.definitions.objects.contains_key(info.name.as_str()))
    {
      return Some(true);
    }
    None
  }

  fn member(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: HookMemberExpression,
    for_name: &str,
  ) -> Option<bool> {
    self.replace_expression(parser, expr.span(parser.ast.ast), for_name)
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    span: Span,
    for_name: &str,
  ) -> Option<bool> {
    self.replace_expression(parser, span, for_name)
  }
}
