use std::sync::Arc;

use rspack_core::{
  BuildMetaExportsType, ConstDependency, ExportsArgument, ModuleArgument, ModuleType,
};
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use swc_next_ecma_ast::{
  ArrowFunctionExpression, Ast, AwaitExpression, CallExpression, Expr, ForOfStatement, Function,
  GetSpan, Program, PropertyDefinition, SourceType, Span, StaticBlock, Stmt, StmtData,
  ThisExpression, UnaryExpression, VariableDeclaration, VariableKind, Visit, VisitWith,
};

use super::{JavascriptParserPlugin, javascript_meta_info_plugin::has_top_level_using_declaration};
use crate::{
  dependency::ESMCompatibilityDependency,
  utils::eval::BasicEvaluatedExpression,
  visitors::{JavascriptParser, create_traceable_error},
};

struct TopLevelAwaitFinder<'a> {
  ast: &'a Ast<'a>,
  found: bool,
}

impl<'a> Visit<'a> for TopLevelAwaitFinder<'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn visit_stmt(&mut self, node: Stmt) {
    if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_expr(&mut self, node: Expr) {
    if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_await_expression(&mut self, _node: AwaitExpression) {
    self.found = true;
  }

  fn visit_for_of_statement(&mut self, node: ForOfStatement) {
    if node.r#await(self.ast) {
      self.found = true;
    } else if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_variable_declaration(&mut self, node: VariableDeclaration) {
    if node.kind(self.ast) == VariableKind::AwaitUsing {
      self.found = true;
    } else if !self.found {
      node.visit_children_with(self);
    }
  }

  fn visit_function(&mut self, _node: Function) {}

  fn visit_arrow_function_expression(&mut self, _node: ArrowFunctionExpression) {}

  fn visit_static_block(&mut self, _node: StaticBlock) {}

  fn visit_property_definition(&mut self, node: PropertyDefinition) {
    node.decorators(self.ast).visit_with(self);
    if node.computed(self.ast) {
      node.key(self.ast).visit_with(self);
    }
  }
}

fn has_esm_declaration(ast: &Ast<'_>, program: Program) -> bool {
  ast.nodes(program.body(ast)).any(|statement| {
    matches!(
      ast.stmt_data(statement),
      StmtData::ImportDeclaration(_)
        | StmtData::ExportNamedDeclaration(_)
        | StmtData::ExportDefaultDeclaration(_)
        | StmtData::ExportAllDeclaration(_)
        | StmtData::TsExportAssignment(_)
        | StmtData::TsNamespaceExportDeclaration(_)
    )
  })
}

fn has_top_level_await(source: &str, ast: &Ast<'_>, program: Program) -> bool {
  if !source.contains("await") {
    return false;
  }
  let mut finder = TopLevelAwaitFinder { ast, found: false };
  program.body(ast).visit_with(&mut finder);
  finder.found
}

impl JavascriptParser<'_> {
  fn throw_top_level_await_error(&mut self, msg: String, span: Span) {
    self.add_error(
      create_traceable_error(
        "JavaScript parse error".into(),
        msg,
        self.source.to_string(),
        span.into(),
      )
      .into(),
    );
  }

  fn handle_top_level_await_at(&mut self, await_lo: u32) {
    if self.is_esm {
      self.build_meta.set_has_top_level_await(true);
    } else {
      self.throw_top_level_await_error(
        "Top-level-await is only supported in ECMAScript Modules".into(),
        Span::new(await_lo, await_lo + AWAIT_LEN),
      );
    }
  }
}

#[derive(Default)]
pub struct ESMDetectionParserPlugin;

// nonHarmonyIdentifiers
fn is_non_esm_identifier(name: &str) -> bool {
  name == "exports" || name == "define"
}

// Port from https://github.com/webpack/webpack/blob/main/lib/dependencies/HarmonyDetectionParserPlugin.js
#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ESMDetectionParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    let is_strict_esm = matches!(parser.module_type, ModuleType::JsEsm);
    let ast = parser.ast.ast;
    let is_esm = is_strict_esm
      || has_esm_declaration(ast, program)
      || (matches!(ast.source_type(), SourceType::Module)
        && has_top_level_await(parser.source, ast, program));

    if is_esm {
      parser.is_esm = true;
      parser.set_strict(true);
      parser.add_presentational_dependency(Arc::new(ESMCompatibilityDependency::new(
        has_top_level_using_declaration(parser.ast.ast, program),
      )));
      parser.build_meta.set_esm(true);
      parser
        .build_meta
        .set_exports_type(BuildMetaExportsType::Namespace);
      parser.build_info.strict = true;
      parser.build_info.exports_argument = ExportsArgument::RspackExports;
    }

    if is_strict_esm {
      parser.build_meta.set_strict_esm_module(true);
      parser.build_info.module_argument = ModuleArgument::RspackModule;
    }

    None
  }

  fn top_level_await_expr(&self, parser: &mut JavascriptParser<'p>, expr: AwaitExpression) {
    parser.handle_top_level_await_at(expr.span(parser.ast.ast).real_lo());
  }

  fn top_level_for_of_await_stmt(&self, parser: &mut JavascriptParser<'p>, stmt: ForOfStatement) {
    parser.handle_top_level_await_at(stmt.span(parser.ast.ast).real_lo() + FOR_LEN);
  }

  fn top_level_await_using_declaration(
    &self,
    parser: &mut JavascriptParser<'p>,
    decl: VariableDeclaration,
  ) {
    parser.handle_top_level_await_at(decl.span(parser.ast.ast).real_lo());
  }

  fn evaluate_typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: UnaryExpression,
    for_name: &str,
  ) -> Option<BasicEvaluatedExpression<'p>> {
    (parser.is_esm && is_non_esm_identifier(for_name)).then(|| {
      let span = expr.span(parser.ast.ast);
      BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi())
    })
  }

  fn r#typeof(
    &self,
    parser: &mut JavascriptParser<'p>,
    _expr: UnaryExpression,
    for_name: &str,
  ) -> Option<bool> {
    (parser.is_esm && is_non_esm_identifier(for_name)).then_some(true)
  }

  fn identifier(
    &self,
    parser: &mut JavascriptParser<'p>,
    _span: Span,
    for_name: &str,
  ) -> Option<bool> {
    (parser.is_esm && is_non_esm_identifier(for_name)).then_some(true)
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if parser.is_esm && is_non_esm_identifier(for_name) {
      if for_name == "define" {
        // Track import bindings in callbacks before skipping AMD handling.
        let ast = parser.ast.ast;
        parser.walk_arguments(ast.nodes(expr.arguments(ast)));
      }
      return Some(true);
    }
    None
  }

  fn this(
    &self,
    parser: &mut JavascriptParser<'p>,
    expr: ThisExpression,
    _for_name: &str,
  ) -> Option<bool> {
    (parser.is_esm && parser.is_top_level_this()).then(|| {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(
        expr.span(parser.ast.ast).into(),
        "undefined".into(),
      )));
      true
    })
  }
}

/// "await".len();
const AWAIT_LEN: u32 = 5;
/// "for ".len();
const FOR_LEN: u32 = 4;
