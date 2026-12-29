use std::sync::Arc;

use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, ConstDependency, DependencyCategory, DependencyRange,
  ImportPhase, ModuleType,
};
use rspack_intern::Atom;
use rspack_plugin_javascript::{
  dependency::{CommonJsRequireDependency, ImportDependency, RequireHeaderDependency},
  visitors::{JavascriptParser, expr_name},
};
use rspack_util::{
  SpanExt, json_stringify_str,
  swc::{AstSubRangeExt, get_swc_next_comments},
};
use swc_next_ecma_ast::{
  Ast, BindingIdentifier, CallExpression, ExprData, GetSpan, IdentifierName, IdentifierReference,
  ImportExpression, NodeKindData, Span, VariableDeclaration, VariableDeclarator, VariableKind,
};

use super::{
  RstestParserPlugin, add_invalid_call_error, call_member_identifiers, is_literal,
  string_literal_value,
};
use crate::{
  dependency::{
    MockIdKind, MockMethod, MockMethodDependency, MockModuleIdDependency,
    RstestDynamicImportOriginDependency, RstestImportDependency,
  },
  init_fragment_ext::{
    RSTEST_ATTR_IMPORT_ACTUAL, RSTEST_ATTR_IMPORT_MOCK, make_rstest_import_attrs,
  },
  mock_resolver::{MOCK_TARGET_REQUEST_PREFIX, calc_default_mocked_target},
};

static RSTEST_MOCK_FIRST_ARG_TAG: &str = "strip the import call from the first arg of mock series";
const RSTEST_API_TAG: &str = "rstest test api";

#[derive(Debug)]
pub(super) struct HoistedRange {
  range: Span,
  call_span: Span,
  secondary_call_spans: Vec<Span>,
  method: &'static str,
}

impl HoistedRange {
  fn contains_call(&self, span: Span) -> bool {
    span_contains(self.call_span, span)
      || self
        .secondary_call_spans
        .iter()
        .any(|secondary| span_contains(*secondary, span))
  }
}

struct MockCallSpec {
  method: MockMethod,
  category: DependencyCategory,
  hoisted_method: Option<&'static str>,
  has_manual_mock_target: bool,
}

enum HoistTarget {
  /// Hoist the call expression itself (standalone statement).
  Call,
  /// Hoist the enclosing variable declaration statement.
  Statement(Span),
  /// Secondary `rs.hoisted` in an already-hoisted multi-declarator statement
  /// (do not emit hoist markers; carries the enclosing statement span to
  /// distinguish sibling declarators from nested hoisted calls).
  SecondaryInStatement(Span),
}

#[derive(Clone, Copy)]
enum RstestApiBinding {
  Esm {
    source_order: i32,
    /// True when imported directly from `@rstest/core` or `rstack/test`
    /// rather than matched heuristically by local name on a re-export module.
    from_rstest_package: bool,
  },
  CommonJs,
  Global,
}

impl RstestApiBinding {
  fn esm_source_order(self) -> Option<i32> {
    match self {
      Self::Esm { source_order, .. } => Some(source_order),
      Self::CommonJs | Self::Global => None,
    }
  }

  fn is_verified_for_diagnostics(self) -> bool {
    match self {
      Self::Esm {
        from_rstest_package,
        ..
      } => from_rstest_package,
      Self::CommonJs | Self::Global => true,
    }
  }
}

fn is_api_name(name: &str) -> bool {
  matches!(name, "rs" | "rstest")
}

fn is_rstest_package(source: &str) -> bool {
  matches!(source, "@rstest/core" | "rstack/test")
}

fn is_non_hoisted_mock_api(name: &str) -> bool {
  matches!(
    name,
    "doMock" | "doMockRequire" | "doUnmock" | "doUnmockRequire" | "resetModules"
  )
}

fn expression_hoist_error_message(method: &str) -> Option<&'static str> {
  match method {
    "mock" => Some(
      "Cannot call `rs.mock` in an expression. Call it as a standalone statement or use `rs.doMock`.",
    ),
    "mockRequire" => Some(
      "Cannot call `rs.mockRequire` in an expression. Call it as a standalone statement or use `rs.doMockRequire`.",
    ),
    "unmock" => Some(
      "Cannot call `rs.unmock` in an expression. Call it as a standalone statement or use `rs.doUnmock`.",
    ),
    "unmockRequire" => Some(concat!(
      "Cannot call `rs.unmockRequire` in an expression. ",
      "Call it as a standalone statement or use `rs.doUnmockRequire`.",
    )),
    "hoisted" => Some(concat!(
      "Cannot call `rs.hoisted` in this expression. ",
      "Call it as a standalone statement or assign it directly in a variable declaration.",
    )),
    _ => None,
  }
}

fn is_valid_hoisted_call(ast: &Ast<'_>, call_expr: CallExpression) -> bool {
  call_expr.arguments(ast).len() == 1
}

fn tag_commonjs_api(
  parser: &mut JavascriptParser,
  declaration: VariableDeclaration,
  local: BindingIdentifier,
) {
  let ast = parser.ast.ast;
  let name = ast.get_utf8(local.name(ast));
  if !is_api_name(name) {
    return;
  }
  if declaration.kind(ast) != VariableKind::Const {
    let semantic = parser.ast.semantic;
    let Some(symbol) = semantic.symbol_of(local.node_id()) else {
      return;
    };
    // A var initializer inside a branch may never run, even when there are no other writes.
    if declaration.kind(ast) == VariableKind::Var {
      let scope = semantic.scope(semantic.scope_of_symbol(symbol));
      let body = match ast.kind_data(scope.node) {
        NodeKindData::Program(p) => p.body(ast),
        NodeKindData::Function(f) => f.body(ast).body(ast),
        NodeKindData::ArrowFunctionExpression(f) => {
          let Some(body) = f.body(ast).as_function_body(ast) else {
            return;
          };
          body.body(ast)
        }
        NodeKindData::FunctionBody(body) => body.body(ast),
        _ => return,
      };
      if !ast
        .nodes(body)
        .any(|stmt| stmt.node_id() == declaration.node_id())
      {
        return;
      }
    }
    if semantic.declaration_ids(symbol).len() != 1
      || semantic
        .iter_references()
        .any(|entry| entry.reference.symbol == Some(symbol) && entry.reference.flags.is_write())
    {
      return;
    }
  }
  parser.tag_variable(
    Atom::from(name),
    RSTEST_API_TAG,
    Some(RstestApiBinding::CommonJs),
  );
}

fn compose_rstest_import_call_key(span: Span) -> String {
  format!(
    "rstest_strip_import_call {} {}",
    span.real_lo(),
    span.real_hi(),
  )
}

fn span_contains(outer: Span, inner: Span) -> bool {
  outer.start <= inner.start && inner.end <= outer.end
}

struct HoistConflict {
  inner_method: &'static str,
  outer_method: &'static str,
  span: Span,
  inside_outer_call: bool,
}

fn add_hoist_conflict_error(parser: &mut JavascriptParser, conflict: &HoistConflict) {
  let HoistConflict {
    inner_method,
    outer_method,
    span,
    inside_outer_call,
  } = *conflict;
  let message = if inside_outer_call {
    format!(
      "Cannot call `rs.{inner_method}` inside `rs.{outer_method}`: both are hoisted to the top of the module and cannot be nested"
    )
  } else {
    format!(
      "Cannot call `rs.{inner_method}` in the same variable declaration as `rs.{outer_method}`: both are hoisted to the top of the module; split them into separate declarations"
    )
  };
  add_invalid_call_error(parser, message, span);
}

impl RstestParserPlugin {
  fn api_binding(&self, parser: &mut JavascriptParser, name: &str) -> Option<RstestApiBinding> {
    if !is_api_name(name) {
      return None;
    }
    if let Some(binding) = parser.get_tag_data::<RstestApiBinding>(name, RSTEST_API_TAG) {
      return Some(*binding);
    }
    (self.config.globals && !parser.is_variable_defined(name)).then_some(RstestApiBinding::Global)
  }

  pub(super) fn is_mock_first_arg_import_call(
    &self,
    parser: &mut JavascriptParser<'_>,
    import_expr: ImportExpression,
  ) -> bool {
    let import_span = import_expr.span(parser.ast.ast);
    parser
      .get_tag_data::<bool>(
        &compose_rstest_import_call_key(import_span),
        RSTEST_MOCK_FIRST_ARG_TAG,
      )
      .is_some()
  }

  fn process_require_actual(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let args = call_expr.arguments(ast);
    if args.len() != 1 {
      add_invalid_call_error(
        parser,
        "`rs.requireActual` function expects 1 argument",
        call_expr.span(ast),
      );
      return Some(true);
    }

    let first_arg = ast.first(args).expect("argument count checked");
    let first_arg_expr = first_arg.as_expr(ast)?;
    let value = string_literal_value(ast, first_arg_expr)?;

    let first_arg_range: DependencyRange = first_arg.span(ast).into();
    let loc = parser.to_dependency_location(first_arg_range);
    let dep = CommonJsRequireDependency::new(
      value,
      first_arg_range,
      Some(call_expr.span(ast).into()),
      parser.in_try,
      loc,
    );
    parser.add_dependency(BoxDependency::new(dep));

    let callee_range = call_expr.callee(ast).span(ast).into();
    let loc = parser.to_dependency_location(callee_range);
    parser.add_presentational_dependency(Arc::new(RequireHeaderDependency::new(callee_range, loc)));
    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      callee_range,
      ".rstest_require_actual".into(),
    )));

    Some(true)
  }

  fn process_import_actual(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let args = call_expr.arguments(ast);
    if args.len() != 1 {
      add_invalid_call_error(
        parser,
        "`rs.importActual` function expects 1 argument",
        call_expr.span(ast),
      );
      return Some(true);
    }

    let first_arg = ast.first(args).expect("argument count checked");
    let first_arg_expr = first_arg.as_expr(ast)?;
    let value = string_literal_value(ast, first_arg_expr)?;

    let attrs = make_rstest_import_attrs(RSTEST_ATTR_IMPORT_ACTUAL);
    let imported_span = first_arg.span(ast);
    let range = call_expr.span(ast).into();
    let dep = BoxDependency::new(ImportDependency::new(
      Atom::from(value.as_str()),
      range,
      Some(attrs),
      ImportPhase::Evaluation,
      parser.in_try,
      get_swc_next_comments(parser.ast.comments, imported_span.start, imported_span.end),
    ));

    let loc = parser.to_dependency_location(range);
    let block = AsyncDependenciesBlock::new(parser.next_block_id(), loc, vec![dep], Some(value));
    parser.add_block(Box::new(block));

    Some(true)
  }

  fn handle_mock_first_arg(
    &self,
    parser: &mut JavascriptParser,
    mock_call_expr: CallExpression,
  ) -> Option<String> {
    let ast = parser.ast.ast;
    let first_arg = ast.first(mock_call_expr.arguments(ast))?;
    let first_arg_expr = first_arg.as_expr(ast)?;

    if let ExprData::ImportExpression(import_call) = ast.expr_data(first_arg_expr) {
      parser.tag_variable::<bool>(
        compose_rstest_import_call_key(import_call.span(ast)).into(),
        RSTEST_MOCK_FIRST_ARG_TAG,
        Some(true),
      );
      string_literal_value(ast, import_call.source(ast))
    } else {
      string_literal_value(ast, first_arg_expr)
    }
  }

  fn check_and_record_hoist(
    &self,
    parser: &mut JavascriptParser,
    range: Span,
    call_span: Span,
    method: &'static str,
  ) -> bool {
    let mut hoisted_ranges = self
      .hoisted_ranges
      .lock()
      .expect("hoisted_ranges lock poisoned");
    // Fast path for source-order disjoint calls (the common case).
    if hoisted_ranges
      .last()
      .is_none_or(|last| last.range.end <= range.start)
    {
      hoisted_ranges.push(HoistedRange {
        range,
        call_span,
        secondary_call_spans: Vec::new(),
        method,
      });
      return true;
    }

    let start_idx = hoisted_ranges.partition_point(|existing| existing.range.end <= range.start);
    if let Some(outer) = hoisted_ranges
      .get(start_idx)
      .filter(|existing| span_contains(existing.range, range))
    {
      let conflict = HoistConflict {
        inner_method: method,
        outer_method: outer.method,
        span: call_span,
        inside_outer_call: outer.contains_call(call_span),
      };
      drop(hoisted_ranges);
      add_hoist_conflict_error(parser, &conflict);
      return false;
    }

    let end_idx = start_idx
      + hoisted_ranges[start_idx..]
        .iter()
        .take_while(|existing| existing.range.start < range.end)
        .count();
    let conflicts: Vec<_> = hoisted_ranges[start_idx..end_idx]
      .iter()
      .map(|existing| HoistConflict {
        inner_method: existing.method,
        outer_method: method,
        span: existing.call_span,
        inside_outer_call: span_contains(call_span, existing.call_span),
      })
      .collect();
    hoisted_ranges.splice(
      start_idx..end_idx,
      [HoistedRange {
        range,
        call_span,
        secondary_call_spans: Vec::new(),
        method,
      }],
    );
    drop(hoisted_ranges);

    for conflict in &conflicts {
      add_hoist_conflict_error(parser, conflict);
    }

    conflicts.is_empty()
  }

  fn check_secondary_hoisted_call(
    &self,
    parser: &mut JavascriptParser,
    stmt_span: Span,
    call_span: Span,
  ) -> bool {
    let mut hoisted_ranges = self
      .hoisted_ranges
      .lock()
      .expect("hoisted_ranges lock poisoned");
    let idx = hoisted_ranges.partition_point(|existing| existing.range.end <= call_span.start);
    if let Some(existing) = hoisted_ranges
      .get_mut(idx)
      .filter(|existing| existing.range.start < call_span.end)
    {
      if existing.range == stmt_span {
        existing.secondary_call_spans.push(call_span);
        return true;
      }
      let conflict = HoistConflict {
        inner_method: "hoisted",
        outer_method: existing.method,
        span: call_span,
        inside_outer_call: existing.contains_call(call_span),
      };
      drop(hoisted_ranges);
      add_hoist_conflict_error(parser, &conflict);
      return false;
    }

    true
  }

  fn check_hoisted_mock_call(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
    spec: &MockCallSpec,
  ) -> bool {
    let Some(method) = spec.hoisted_method else {
      return true;
    };
    let call_span = call_expr.span(parser.ast.ast);
    self.check_and_record_hoist(parser, call_span, call_span, method)
  }

  fn process_mock(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
    spec: MockCallSpec,
    test_api_import_source_order: Option<i32>,
  ) {
    let ast = parser.ast.ast;
    let args = call_expr.arguments(ast);
    match args.len() {
      1 => {
        let first_arg = ast.first(args).expect("argument count checked");
        let Some(lit_str) = self.handle_mock_first_arg(parser, call_expr) else {
          return;
        };

        if !self.check_hoisted_mock_call(parser, call_expr, &spec) {
          return;
        }

        let kind = if spec.method == MockMethod::Unmock {
          MockIdKind::Unmock
        } else {
          MockIdKind::MockFull
        };
        let dep = MockModuleIdDependency::new(
          lit_str.clone(),
          first_arg.span(ast).into(),
          spec.category,
          spec.has_manual_mock_target.then(|| ", ".to_string()),
          kind,
        );
        parser.add_dependency(BoxDependency::new(dep));

        parser.add_presentational_dependency(Arc::new(
          MockMethodDependency::new(
            call_expr.span(ast).into(),
            call_expr.callee(ast).span(ast).into(),
            lit_str.clone(),
            spec.hoisted_method.is_some(),
            spec.method,
          )
          // For 1-arg `rs.unmock('X')` (no manual mock target): append request after the id.
          // For 1-arg auto-mock: request rides the synthetic-target suffix below instead —
          // skip here to avoid a same-offset collision.
          .with_request_arg_end(
            (!spec.has_manual_mock_target).then(|| first_arg.span(ast).real_hi()),
          )
          .with_test_api_import_source_order(test_api_import_source_order),
        ));

        if spec.has_manual_mock_target {
          let first_arg_span = first_arg.span(ast);
          let second_arg = Span::new(first_arg_span.end, first_arg_span.end);
          parser.add_dependency(BoxDependency::new(
            MockModuleIdDependency::new(
              format!("{MOCK_TARGET_REQUEST_PREFIX}{lit_str}"),
              second_arg.into(),
              spec.category,
              // Render the synthetic target id followed by the clean request
              // literal, yielding `rstest_mock(<id>, <targetId>, "X")`.
              Some(format!(", {}", json_stringify_str(&lit_str))),
              MockIdKind::ManualOrRequireMock,
            )
            // `rs.mock('X')` first tries to resolve a manual mock target. If no
            // `__mocks__` file exists, fall back to Vitest-style automocking by
            // passing `{ mock: true }` to the runtime, equivalent to
            // `rs.mock('X', { mock: true })`.
            .with_missing_module_fallback("{ mock: true }".to_string()),
          ));
        }
      }
      // mock a module
      2 => {
        let first_arg = ast.first(args).expect("argument count checked");
        let second_arg = ast.second(args).expect("argument count checked");

        if first_arg.is_spread_element(ast) || second_arg.is_spread_element(ast) {
          return;
        }

        let Some(lit_str) = self.handle_mock_first_arg(parser, call_expr) else {
          add_invalid_call_error(
            parser,
            "`rs.mock` function expects a string literal as the first argument",
            call_expr.span(ast),
          );
          return;
        };

        if !self.check_hoisted_mock_call(parser, call_expr, &spec) {
          return;
        }

        let kind = if spec.method == MockMethod::Unmock {
          MockIdKind::Unmock
        } else if second_arg.as_expr(ast).is_some_and(|expr| {
          matches!(
            ast.expr_data(expr),
            ExprData::ArrowFunctionExpression(_) | ExprData::Function(_)
          )
        }) {
          MockIdKind::MockInlineFactory
        } else {
          MockIdKind::MockFull
        };
        let module_dep = MockModuleIdDependency::new(
          lit_str.clone(),
          first_arg.span(ast).into(),
          spec.category,
          None,
          kind,
        );

        parser.add_presentational_dependency(Arc::new(
          MockMethodDependency::new(
            call_expr.span(ast).into(),
            call_expr.callee(ast).span(ast).into(),
            lit_str,
            spec.hoisted_method.is_some(),
            spec.method,
          )
          // 2-arg `rs.mock('X', factory)`: append request after the factory.
          .with_request_arg_end(Some(second_arg.span(ast).real_hi()))
          .with_test_api_import_source_order(test_api_import_source_order),
        ));
        parser.add_dependency(BoxDependency::new(module_dep));
      }
      _ => {
        add_invalid_call_error(
          parser,
          "`rs.mock` function expects 1 or 2 arguments",
          call_expr.span(ast),
        );
      }
    }
  }

  fn hoisted(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
    hoist_target: HoistTarget,
    test_api_import_source_order: Option<i32>,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if !is_valid_hoisted_call(ast, call_expr) {
      add_invalid_call_error(
        parser,
        "`rs.hoisted` function expects 1 argument",
        call_expr.span(ast),
      );
      return Some(false);
    }

    let call_span = call_expr.span(ast);
    let can_emit = match hoist_target {
      HoistTarget::Statement(stmt_span) => {
        self.check_and_record_hoist(parser, stmt_span, call_span, "hoisted")
      }
      HoistTarget::Call => self.check_and_record_hoist(parser, call_span, call_span, "hoisted"),
      HoistTarget::SecondaryInStatement(stmt_span) => {
        self.check_secondary_hoisted_call(parser, stmt_span, call_span)
      }
    };
    if !can_emit {
      return Some(false);
    }

    let callee_span = call_expr.callee(ast).span(ast);
    let request = call_span.real_lo().to_string();
    let dep = match hoist_target {
      HoistTarget::Statement(stmt_span) => MockMethodDependency::new_with_statement_range(
        call_span.into(),
        callee_span.into(),
        stmt_span.into(),
        request,
        true,
        MockMethod::Hoisted,
      ),
      HoistTarget::Call | HoistTarget::SecondaryInStatement(_) => MockMethodDependency::new(
        call_span.into(),
        callee_span.into(),
        request,
        matches!(hoist_target, HoistTarget::Call),
        MockMethod::Hoisted,
      ),
    };
    parser.add_presentational_dependency(Arc::new(
      dep.with_test_api_import_source_order(test_api_import_source_order),
    ));
    Some(false)
  }

  fn reset_modules(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if !call_expr.arguments(ast).is_empty() {
      add_invalid_call_error(
        parser,
        "`rs.resetModules` function expects 0 arguments",
        call_expr.span(ast),
      );
      return Some(true);
    }

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      call_expr.callee(ast).span(ast).into(),
      format!(
        "{}.rstest_reset_modules",
        parser.parser_runtime_requirements.require
      )
      .into(),
    )));
    Some(true)
  }

  fn load_mock(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
    is_esm: bool,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let args = call_expr.arguments(ast);
    if args.len() != 1 {
      add_invalid_call_error(
        parser,
        "`rs.importMock` or `rs.requireMock` function expects 1 argument",
        call_expr.span(ast),
      );
      return Some(true);
    }

    let first_arg = ast.first(args).expect("argument count checked");
    if let Some(first_arg_expr) = first_arg.as_expr(ast)
      && let Some(value) = string_literal_value(ast, first_arg_expr)
    {
      let mocked_target = calc_default_mocked_target(&value, &self.config.manual_mock_root);
      let mocked_target = mocked_target.as_str();
      if is_esm {
        let imported_span = first_arg.span(ast);
        let attrs = make_rstest_import_attrs(RSTEST_ATTR_IMPORT_MOCK);
        let range = call_expr.span(ast).into();
        let import_dep = ImportDependency::new(
          Atom::from(mocked_target),
          range,
          Some(attrs),
          ImportPhase::Evaluation,
          parser.in_try,
          get_swc_next_comments(parser.ast.comments, imported_span.start, imported_span.end),
        );
        let dep = BoxDependency::new(RstestImportDependency::new(import_dep, value));

        let loc = parser.to_dependency_location(range);
        let block = AsyncDependenciesBlock::new(
          parser.next_block_id(),
          loc,
          vec![dep],
          Some(mocked_target.to_string()),
        );
        parser.add_block(Box::new(block));
        return Some(true);
      }

      let first_arg_range = first_arg.span(ast).into();
      if self.config.update_require_mock_api {
        let resource_path = parser.resource_data.path()?;
        let suffix = format!(
          ", {}, {}",
          json_stringify_str(&value),
          json_stringify_str(resource_path.as_str()),
        );
        let dep = MockModuleIdDependency::new(
          mocked_target.to_string(),
          first_arg_range,
          DependencyCategory::CommonJS,
          Some(suffix),
          MockIdKind::ManualOrRequireMock,
        )
        .with_missing_module_fallback("null".to_string());
        parser.add_dependency(BoxDependency::new(dep));
        parser.add_presentational_dependency(Arc::new(ConstDependency::new(
          call_expr.callee(ast).span(ast).into(),
          format!(
            "{}.rstest_require_mock",
            parser.parser_runtime_requirements.require
          )
          .into(),
        )));
        return Some(true);
      }

      let loc = parser.to_dependency_location(first_arg_range);
      let dep = CommonJsRequireDependency::new(
        mocked_target.to_string(),
        first_arg_range,
        Some(call_expr.span(ast).into()),
        parser.in_try,
        loc,
      );

      let callee_range = call_expr.callee(ast).span(ast).into();
      let loc = parser.to_dependency_location(callee_range);
      parser
        .add_presentational_dependency(Arc::new(RequireHeaderDependency::new(callee_range, loc)));
      parser.add_dependency(BoxDependency::new(dep));
      return Some(true);
    }

    if first_arg
      .as_expr(ast)
      .is_some_and(|first_arg_expr| is_literal(ast, first_arg_expr))
    {
      return None;
    }

    if (is_esm && self.config.update_import_mock_api)
      || (!is_esm && self.config.update_require_mock_api)
    {
      let resource_path = parser.resource_data.path()?;
      parser.add_presentational_dependency(Arc::new(
        RstestDynamicImportOriginDependency::new_mock(
          call_expr.callee(ast).span(ast).into(),
          first_arg.span(ast).real_hi(),
          resource_path.as_str().to_string(),
          is_esm,
        ),
      ));
      parser.walk_arguments(ast.nodes(args));
      return Some(true);
    }

    None
  }

  pub(super) fn handle_rstest_method_call(
    &self,
    parser: &mut JavascriptParser,
    call_expr: CallExpression,
    ident: IdentifierReference,
    prop: IdentifierName,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    let ident_name_str = ast.get_utf8(ident.name(ast));
    let property_name = ast.get_utf8(prop.name(ast));
    let test_api_import_source_order = self.api_binding(parser, ident_name_str)?.esm_source_order();

    let mock_call = match property_name {
      "mock" => Some((
        MockCallSpec {
          method: MockMethod::Mock,
          category: DependencyCategory::Esm,
          hoisted_method: Some("mock"),
          has_manual_mock_target: true,
        },
        false,
      )),
      "mockRequire" => Some((
        MockCallSpec {
          method: MockMethod::MockRequire,
          category: DependencyCategory::CommonJS,
          hoisted_method: Some("mockRequire"),
          has_manual_mock_target: true,
        },
        false,
      )),
      "doMock" => Some((
        MockCallSpec {
          method: MockMethod::DoMock,
          category: DependencyCategory::Esm,
          hoisted_method: None,
          has_manual_mock_target: true,
        },
        false,
      )),
      "doMockRequire" => Some((
        MockCallSpec {
          method: MockMethod::DoMockRequire,
          category: DependencyCategory::CommonJS,
          hoisted_method: None,
          has_manual_mock_target: true,
        },
        false,
      )),
      "unmock" => Some((
        MockCallSpec {
          method: MockMethod::Unmock,
          category: DependencyCategory::Esm,
          hoisted_method: Some("unmock"),
          has_manual_mock_target: false,
        },
        true,
      )),
      "doUnmock" => Some((
        MockCallSpec {
          method: MockMethod::Unmock,
          category: DependencyCategory::Esm,
          hoisted_method: None,
          has_manual_mock_target: false,
        },
        true,
      )),
      "unmockRequire" => Some((
        MockCallSpec {
          method: MockMethod::Unmock,
          category: DependencyCategory::CommonJS,
          hoisted_method: Some("unmockRequire"),
          has_manual_mock_target: false,
        },
        true,
      )),
      "doUnmockRequire" => Some((
        MockCallSpec {
          method: MockMethod::Unmock,
          category: DependencyCategory::CommonJS,
          hoisted_method: None,
          has_manual_mock_target: false,
        },
        true,
      )),
      _ => None,
    };

    if let Some((spec, short_circuit)) = mock_call {
      self.process_mock(parser, call_expr, spec, test_api_import_source_order);
      return Some(short_circuit);
    }

    match property_name {
      // rs.importActual and rs.requireActual are handled by call_member_chain hook.
      "importMock" => self.load_mock(parser, call_expr, true),
      "requireMock" => self.load_mock(parser, call_expr, false),
      "resetModules" => self.reset_modules(parser, call_expr),
      "hoisted" => self.hoisted(
        parser,
        call_expr,
        HoistTarget::Call,
        test_api_import_source_order,
      ),
      _ => None,
    }
  }

  pub(super) fn handle_pre_declarator(
    &self,
    parser: &mut JavascriptParser<'_>,
    declarator: VariableDeclarator,
    declaration: VariableDeclaration,
  ) -> Option<bool> {
    let ast = parser.ast.ast;
    if !matches!(
      parser.module_type,
      ModuleType::JsAuto | ModuleType::JsDynamic
    ) {
      return None;
    }
    let init = declarator.init(ast)?;
    let (call, member) = if let Some(member) = init.as_member_expression(ast) {
      let property = member.property(ast).as_identifier_name(ast)?;
      if member.computed(ast) || !is_api_name(ast.get_utf8(property.name(ast))) {
        return None;
      }
      (member.object(ast).as_call_expression(ast)?, true)
    } else {
      (init.as_call_expression(ast)?, false)
    };
    let require = call.callee(ast).as_identifier_reference(ast)?;
    let args = call.arguments(ast);
    if args.len() != 1 || ast.get_utf8(require.name(ast)) != expr_name::REQUIRE {
      return None;
    }
    let request = ast.first(args)?.as_expr(ast)?.as_string_literal(ast)?;
    if !ast
      .get_wtf8(request.value(ast))
      .as_str()
      .is_some_and(is_rstest_package)
      || parser.is_variable_defined(expr_name::REQUIRE)
    {
      return None;
    }
    if member {
      tag_commonjs_api(
        parser,
        declaration,
        declarator.id(ast).as_binding_identifier(ast)?,
      );
    } else {
      let pattern = declarator.id(ast).as_object_pattern(ast)?;
      for property in ast.nodes(pattern.properties(ast)) {
        if !property.computed(ast)
          && let Some(key) = property.key(ast).as_identifier_name(ast)
          && is_api_name(ast.get_utf8(key.name(ast)))
          && let Some(local) = property.value(ast).as_binding_identifier(ast)
        {
          tag_commonjs_api(parser, declaration, local);
        }
      }
    }
    None
  }

  pub(super) fn tag_esm_api_import(
    &self,
    parser: &mut JavascriptParser<'_>,
    source: &Atom,
    export_name: Option<&Atom>,
    identifier_name: &Atom,
  ) {
    if is_api_name(identifier_name.as_str()) {
      let from_rstest_package = is_rstest_package(source.as_str())
        && export_name.is_some_and(|name| is_api_name(name.as_str()));
      let source_order = parser.current_esm_import_order();
      parser.tag_variable(
        identifier_name.clone(),
        RSTEST_API_TAG,
        Some(RstestApiBinding::Esm {
          source_order,
          from_rstest_package,
        }),
      );
    }
  }

  fn declarator_hoisted_call(
    &self,
    parser: &mut JavascriptParser<'_>,
    decl: VariableDeclarator,
  ) -> Option<(CallExpression, Option<i32>)> {
    let ast = parser.ast.ast;
    let init = decl.init(ast)?;
    let call_expr = match ast.expr_data(init) {
      ExprData::CallExpression(call) => call,
      ExprData::AwaitExpression(await_expr) => await_expr.argument(ast).as_call_expression(ast)?,
      _ => return None,
    };
    let (obj_ident, prop_ident) = call_member_identifiers(ast, call_expr)?;
    // Only `rs.hoisted(...)` needs statement-level hoisting in `declarator`.
    // Other APIs (such as `importMock`/`requireMock` and non-hoisted mock calls)
    // are handled by `call_member_chain` so `walk_pattern` and `walk_await_expression`
    // run normally.
    if ast.get_utf8(prop_ident.name(ast)) != "hoisted" {
      return None;
    }
    let source_order = self
      .api_binding(parser, ast.get_utf8(obj_ident.name(ast)))?
      .esm_source_order();
    Some((call_expr, source_order))
  }

  pub(super) fn handle_declarator(
    &self,
    parser: &mut JavascriptParser<'_>,
    expr: VariableDeclarator,
    stmt: VariableDeclaration,
  ) -> Option<bool> {
    if !self.config.hoist_mock_module {
      return None;
    }

    let (call_expr, test_api_import_source_order) = self.declarator_hoisted_call(parser, expr)?;
    let ast = parser.ast.ast;
    let expr_start = expr.span(ast).start;
    // In multi-declarator statements like `const a = rs.hoisted(...), b = rs.hoisted(...)`,
    // wrap the enclosing statement only once on the first `rs.hoisted` declarator so we do not
    // emit duplicate hoist markers or duplicate the declaration.
    let has_prior_hoisted = stmt.declarators(ast).len() > 1
      && ast
        .nodes(stmt.declarators(ast))
        .take_while(|decl| decl.span(ast).start < expr_start)
        .any(|decl| {
          self
            .declarator_hoisted_call(parser, decl)
            .is_some_and(|(call, _)| is_valid_hoisted_call(ast, call))
        });
    let stmt_span = stmt.span(ast);
    let hoist_target = if has_prior_hoisted {
      HoistTarget::SecondaryInStatement(stmt_span)
    } else {
      HoistTarget::Statement(stmt_span)
    };

    let result = self.hoisted(
      parser,
      call_expr,
      hoist_target,
      test_api_import_source_order,
    );
    if result == Some(false) {
      self.mark_handled_statement_call(call_expr.span(ast));
    }
    result
  }

  pub(super) fn mark_handled_statement_call(&self, call_span: Span) {
    self
      .handled_statement_calls
      .lock()
      .expect("handled_statement_calls lock poisoned")
      .insert(call_span);
  }

  fn is_handled_statement_call(&self, call_span: Span) -> bool {
    self
      .handled_statement_calls
      .lock()
      .expect("handled_statement_calls lock poisoned")
      .contains(&call_span)
  }

  pub(super) fn handle_call_member_chain(
    &self,
    parser: &mut JavascriptParser<'_>,
    call_expr: CallExpression,
    for_name: &str,
    members: &[Atom],
  ) -> Option<bool> {
    if members.len() != 1 {
      return None;
    }

    let (ident, prop_ident) = call_member_identifiers(parser.ast.ast, call_expr)?;
    let name = parser.ast.ast.get_utf8(ident.name(parser.ast.ast));
    let binding = self.api_binding(parser, name)?;
    let should_handle = match binding {
      // An ESM import can be consumed before dispatch reaches RSTEST_API_TAG.
      RstestApiBinding::Esm { .. } => true,
      RstestApiBinding::CommonJs => for_name == RSTEST_API_TAG,
      RstestApiBinding::Global => for_name == name,
    };
    if !should_handle {
      return None;
    }

    match members[0].as_str() {
      "requireActual" => self.process_require_actual(parser, call_expr),
      "importActual" => self.process_import_actual(parser, call_expr),
      "importMock" => self.load_mock(parser, call_expr, true),
      "requireMock" => self.load_mock(parser, call_expr, false),
      // Non-hoisted mock APIs run in place, so they also work outside
      // statement position, e.g. `afterAll(() => rs.doUnmock('./foo'))` or
      // `void 0, rs.doMock('./foo', factory)`.
      // Statement-level calls are already handled by the `statement` hook.
      prop if self.config.hoist_mock_module && is_non_hoisted_mock_api(prop) => {
        if self.is_handled_statement_call(call_expr.span(parser.ast.ast)) {
          return None;
        }
        self.handle_rstest_method_call(parser, call_expr, ident, prop_ident)
      }
      prop if self.config.hoist_mock_module && binding.is_verified_for_diagnostics() => {
        let message = expression_hoist_error_message(prop)?;
        let call_span = call_expr.span(parser.ast.ast);
        if self.is_handled_statement_call(call_span) {
          return None;
        }
        add_invalid_call_error(parser, message, call_span);
        Some(true)
      }
      _ => None,
    }
  }
}
