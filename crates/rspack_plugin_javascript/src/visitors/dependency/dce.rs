//! DCE consumes either a literal plan or rewritten source before dependency collection.
//! See Oxc's tree-shake-only pass and symbol liveness analysis:
//! https://github.com/oxc-project/oxc/tree/574b02ecbd6084c438b4b07d73afa7cae43c514c/crates/oxc_minifier/src
//!
//! Scan executable code first. A removable declaration is visited only when
//! a live reference or direct eval reaches it. Marking before expanding a
//! declaration handles cycles without building a graph of reference edges.
//! Only the final dependency walk emits edits.

use fixedbitset::FixedBitSet;
use rspack_util::swc::AstSubRangeExt;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::*;
use swc_next_ecma_semantic::SymbolFlags;

use super::{JavascriptParser, WalkMode};
use crate::{
  parser_plugin::side_effects_parser_plugin::has_pure_comment,
  utils::eval::{BasicEvaluatedExpression, evaluate_to_boolean},
};

enum SwitchEntry {
  Case(NodeId),
  NoMatch,
}

#[derive(Clone, Copy)]
pub(crate) struct LogicalBranch {
  pub keep_right: bool,
  pub replace_left: bool,
}

impl LogicalBranch {
  fn decide(operator: LogicalOperator, left: &BasicEvaluatedExpression<'_>) -> Option<Self> {
    let pure = !left.could_have_side_effects();
    let (keep_right, replace_left) = match operator {
      LogicalOperator::NullishCoalescing => {
        let keep = left.as_nullish()?;
        (keep, pure && keep)
      }
      LogicalOperator::And | LogicalOperator::Or => {
        let value = left.as_bool()?;
        let keep = value == (operator == LogicalOperator::And);
        // If the expression returns its left operand, preserve its type and value.
        (keep, pure && (keep || left.is_bool()))
      }
    };
    Some(Self {
      keep_right,
      replace_left,
    })
  }
}

pub(crate) enum Action {
  Remove,
  RemoveUnreachable,
  Boolean(bool),
  Logical(LogicalBranch),
  SkipLoop,
  Unreachable,
  Exits,
  SkipCaseTest,
}

pub(crate) type Plan = FxHashMap<NodeId, Action>;

impl<'a> JavascriptParser<'a> {
  // Values known to DCE need no further evaluation. Plugin-dependent
  // expressions can only be resolved after entering their parser scope.
  pub(crate) fn known_condition(&self, test: Expr) -> Option<bool> {
    if let Some(Action::Boolean(value)) = self.dce_action(test.node_id()) {
      return Some(*value);
    }
    None
  }

  pub(crate) fn logical_branch(&mut self, expr: LogicalExpression) -> Option<LogicalBranch> {
    if let Some(Action::Logical(branch)) = self.dce_action(expr.node_id()) {
      return Some(*branch);
    }
    let ast = self.ast.ast;
    LogicalBranch::decide(
      expr.operator(ast),
      &self.evaluate_expression(expr.left(ast)),
    )
  }

  pub(super) fn apply_statement_action(&mut self, stmt: Stmt) -> bool {
    match self.dce_action(stmt.node_id()) {
      Some(Action::Remove) => {
        let span = stmt.span(self.ast.ast);
        self.walk_removed(span, |parser| parser.walk_statement(stmt));
        self.remove_statement(span);
      }
      Some(Action::RemoveUnreachable) => self.remove_statement(stmt.span(self.ast.ast)),
      Some(Action::Unreachable) => crate::parser_plugin::replace_unreachable_statement(self, stmt),
      _ => return false,
    }
    true
  }

  pub(super) fn record_branch(&mut self, stmt: IfStatement, result: bool) {
    if !self.is_top_level_scope()
      && let WalkMode::CollectDependencies(plan) = &mut self.walk_mode
    {
      plan.insert(stmt.test(self.ast.ast).node_id(), Action::Boolean(result));
    }
  }

  // Scripts and plugin bailouts have no liveness pass. Use the same exit
  // rules as the analysis, with the branch decisions made by their hooks.
  pub(super) fn walk_statements_without_plan(
    &mut self,
    statements: SubRange<Stmt>,
    block: Option<NodeId>,
  ) {
    let ast = self.ast.ast;
    let mut reachable = true;
    for stmt in ast.nodes(statements) {
      if !reachable && !matches!(ast.kind_data(stmt.node_id()), NodeKindData::Function(_)) {
        crate::parser_plugin::replace_unreachable_statement(self, stmt);
        continue;
      }
      self.walk_statement(stmt);
      if let WalkMode::CollectDependencies(plan) = &self.walk_mode {
        reachable &= !exits(ast, plan, stmt);
      }
    }
    if !reachable
      && let Some(id) = block
      && let WalkMode::CollectDependencies(plan) = &mut self.walk_mode
    {
      plan.insert(id, Action::Exits);
    }
  }

  pub(super) fn skip_case_test(&self, case: SwitchCase) -> bool {
    matches!(self.dce_action(case.node_id()), Some(Action::SkipCaseTest))
  }

  pub(super) fn skip_loop(&self, node: NodeId) -> bool {
    matches!(self.dce_action(node), Some(Action::SkipLoop))
  }

  pub(super) fn is_dead(&self, node: NodeId) -> bool {
    matches!(self.dce_action(node), Some(Action::Remove))
  }

  fn dce_action(&self, node: NodeId) -> Option<&Action> {
    if let WalkMode::Dce(plan) = &self.walk_mode
      && self.active_synthetic_ast.is_none()
      && self.is_esm
    {
      return plan.get(&node);
    }
    None
  }
}

// Shared by analysis and by modules that only collect dependencies.
// Never propagate a jump out of a loop, switch, or labeled statement.
fn exits(ast: &Ast<'_>, plan: &Plan, stmt: Stmt) -> bool {
  let block_exits =
    |block: BlockStatement| matches!(plan.get(&block.node_id()), Some(Action::Exits));
  match ast.kind_data(stmt.node_id()) {
    NodeKindData::BreakStatement(_)
    | NodeKindData::ContinueStatement(_)
    | NodeKindData::ReturnStatement(_)
    | NodeKindData::ThrowStatement(_) => true,
    NodeKindData::BlockStatement(block) => block_exits(block),
    NodeKindData::IfStatement(branch) => {
      let consequent = branch.consequent(ast);
      let alternate = branch.alternate(ast);
      match plan.get(&branch.test(ast).node_id()) {
        Some(Action::Boolean(true)) => exits(ast, plan, consequent),
        Some(Action::Boolean(false)) => alternate.is_some_and(|alt| exits(ast, plan, alt)),
        _ => exits(ast, plan, consequent) && alternate.is_some_and(|alt| exits(ast, plan, alt)),
      }
    }
    NodeKindData::TryStatement(stmt) => {
      stmt.finalizer(ast).is_some_and(block_exits)
        || (block_exits(stmt.block(ast))
          && stmt
            .handler(ast)
            .is_none_or(|handler| block_exits(handler.body(ast))))
    }
    _ => false,
  }
}

struct Analysis<'p, 'a> {
  parser: &'p mut JavascriptParser<'a>,
  // Both tables use the original SWC symbol indices. Keep live declarations
  // available for constant evaluation after their children have been visited.
  candidates: Vec<Option<NodeId>>,
  live: FixedBitSet,
  pending: Vec<NodeId>,
  observed: FxHashSet<ScopeId>,
  plan: Plan,
}

pub(super) fn analyze(parser: &mut JavascriptParser<'_>) -> Plan {
  let program = parser.ast.program;
  let count = parser.definitions_db.symbol_count();
  let mut analysis = Analysis {
    parser,
    candidates: vec![None; count],
    live: FixedBitSet::with_capacity(count),
    pending: Vec::new(),
    observed: FxHashSet::default(),
    plan: Plan::default(),
  };
  program.visit_with(&mut analysis);
  analysis.finish()
}

impl<'a> Analysis<'_, 'a> {
  fn finish(mut self) -> Plan {
    let ast = self.parser.ast.ast;
    while let Some(node) = self.pending.pop() {
      // A live lexical binding after a jump must stay in the TDZ. Its
      // initializer is still unreachable.
      if matches!(self.plan.get(&node), Some(Action::Unreachable)) {
        continue;
      }
      match ast.kind_data(node) {
        NodeKindData::Function(f) => f.visit_children_with(&mut self),
        NodeKindData::Class(class) => class.visit_children_with(&mut self),
        NodeKindData::VariableDeclarator(item) => item.visit_children_with(&mut self),
        _ => unreachable!("unexpected DCE candidate"),
      }
    }
    for (index, node) in self.candidates.into_iter().enumerate() {
      if let Some(node) = node
        && !self.live.contains(index)
      {
        // After a jump the original walker never saw the initializer,
        // so it cannot contribute a Provide dependency either.
        self
          .plan
          .entry(node)
          .and_modify(|action| {
            debug_assert!(matches!(action, Action::Unreachable));
            *action = Action::RemoveUnreachable;
          })
          .or_insert(Action::Remove);
      }
    }
    self.plan
  }

  // The first reference may precede the declaration. Whichever comes
  // second queues the node exactly once.
  fn mark(&mut self, symbol: SymbolId) {
    let index = symbol.index();
    if !self.live.put(index)
      && let Some(node) = self.candidates[index]
    {
      self.pending.push(node);
    }
  }

  fn reference(&mut self, node: NodeId) {
    let semantic = self.parser.ast.semantic;
    if let Some(reference) = semantic.reference_of(node) {
      for symbol in semantic.reference_candidates(reference) {
        self.mark(symbol);
      }
    }
  }

  fn observe_scope(&mut self, mut scope: ScopeId) {
    let semantic = self.parser.ast.semantic;
    while self.observed.insert(scope) {
      for symbol in semantic.bindings(scope) {
        self.mark(symbol);
      }
      let Some(parent) = semantic.scope(scope).parent else {
        break;
      };
      scope = parent;
    }
  }

  fn declaration(&mut self, node: NodeId, id: BindingIdentifier, visit: impl FnOnce(&mut Self)) {
    let semantic = self.parser.ast.semantic;
    let Some(symbol) = semantic.symbol_of(id.node_id()) else {
      return visit(self);
    };
    if semantic
      .symbol(symbol)
      .flags
      .intersects(SymbolFlags::EXPORTED | SymbolFlags::IS_DEFAULT)
      || semantic.declarations(symbol).len() != 1
      || semantic.linked_symbols(symbol).nth(1).is_some()
    {
      return visit(self);
    }
    self.candidates[symbol.index()] = Some(node);
    if self.live.contains(symbol.index()) {
      self.pending.push(node);
    }
  }

  // Bound work even for long or branching alias chains. Failure to prove a
  // value leaves both its references and the original expression intact.
  fn value(&mut self, expr: Expr) -> Option<BasicEvaluatedExpression<'a>> {
    self.evaluate(expr, &mut 64)
  }

  fn evaluate(&mut self, expr: Expr, budget: &mut u8) -> Option<BasicEvaluatedExpression<'a>> {
    *budget = budget.checked_sub(1)?;
    let ast = self.parser.ast.ast;
    let semantic = self.parser.ast.semantic;
    let span = expr.span(ast);
    let boolean = |value| evaluate_to_boolean(value, span.start, span.end);
    if let Some(value) = self
      .parser
      .ast
      .literals
      .and_then(|map| map.get(&expr.node_id()))
    {
      return Some(value.evaluate(false, span.start, span.end));
    }
    match ast.expr_data(expr) {
      ExprData::IdentifierReference(id) => {
        let reference = semantic.reference(semantic.reference_of(id.node_id())?);
        let symbol = reference.symbol?;
        if !semantic
          .symbol(symbol)
          .flags
          .contains(SymbolFlags::CONST_VAR)
          || !self.initialized(symbol, reference.scope, id.node_id())
        {
          return None;
        }
        let NodeKindData::VariableDeclarator(decl) =
          ast.kind_data(self.candidates[symbol.index()]?)
        else {
          return None;
        };
        self.evaluate(decl.init(ast)?, budget)
      }
      ExprData::UnaryExpression(unary) if unary.operator(ast) == UnaryOperator::LogicalNot => Some(
        boolean(!self.evaluate(unary.argument(ast), budget)?.as_bool()?),
      ),
      ExprData::BinaryExpression(binary)
        if matches!(
          binary.operator(ast),
          BinaryOperator::StrictEqual | BinaryOperator::StrictNotEqual
        ) =>
      {
        let left = self.evaluate(binary.left(ast), budget)?;
        let right = self.evaluate(binary.right(ast), budget)?;
        Some(boolean(
          left.compare_compile_time_value(&right)
            == (binary.operator(ast) == BinaryOperator::StrictEqual),
        ))
      }
      ExprData::LogicalExpression(logical) => {
        let left = self.evaluate(logical.left(ast), budget)?;
        if LogicalBranch::decide(logical.operator(ast), &left)?.keep_right {
          self.evaluate(logical.right(ast), budget)
        } else {
          Some(left)
        }
      }
      ExprData::ConditionalExpression(cond) => {
        let test = self.evaluate(cond.test(ast), budget)?.as_bool()?;
        self.evaluate(
          if test {
            cond.consequent(ast)
          } else {
            cond.alternate(ast)
          },
          budget,
        )
      }
      _ if constant(self.parser.ast, expr) => {
        let value = self.parser.evaluate_expression(expr);
        (value.is_compile_time_value() && !value.could_have_side_effects()).then_some(value)
      }
      _ => None,
    }
  }

  fn condition(&mut self, test: Expr) -> Option<bool> {
    if let Some(Action::Boolean(value)) = self.plan.get(&test.node_id()) {
      return Some(*value);
    }
    let value = self.value(test)?.as_bool()?;
    self.plan.insert(test.node_id(), Action::Boolean(value));
    Some(value)
  }

  fn logical_branch(&mut self, expr: LogicalExpression) -> Option<LogicalBranch> {
    if let Some(Action::Logical(branch)) = self.plan.get(&expr.node_id()) {
      return Some(*branch);
    }
    let ast = self.parser.ast.ast;
    let branch = LogicalBranch::decide(expr.operator(ast), &self.value(expr.left(ast))?)?;
    self.plan.insert(expr.node_id(), Action::Logical(branch));
    Some(branch)
  }

  // A function declared after a jump can still be called before it. The
  // walker preserves lexical bindings and hoisted vars for the other statements.
  fn statements(&mut self, body: SubRange<Stmt>, mut reachable: bool) -> bool {
    let ast = self.parser.ast.ast;
    for stmt in ast.nodes(body) {
      let kind = ast.kind_data(stmt.node_id());
      if !reachable && !matches!(kind, NodeKindData::Function(_)) {
        self.plan.insert(stmt.node_id(), Action::Unreachable);
        // Only a live read (or eval) needs an uninitialized lexical binding.
        // No reference inside the skipped initializer is live.
        let binding = match kind {
          NodeKindData::Class(class) => class.id(ast),
          NodeKindData::VariableDeclaration(decl)
            if decl.kind(ast) != VariableKind::Var && decl.declarators(ast).len() == 1 =>
          {
            ast
              .nodes(decl.declarators(ast))
              .next()
              .and_then(|d| d.id(ast).as_binding_identifier(ast))
          }
          _ => None,
        };
        if let Some(id) = binding {
          self.declaration(stmt.node_id(), id, |_| {});
        }
        continue;
      }
      stmt.visit_with(self);
      reachable &= !exits(ast, &self.plan, stmt);
    }
    reachable
  }

  // An unknown case test may run code or select an earlier arm. In that
  // situation every case remains a possible entry point.
  fn switch_entry(&mut self, stmt: SwitchStatement) -> Option<SwitchEntry> {
    let ast = self.parser.ast.ast;
    let value = self.value(stmt.discriminant(ast))?;
    let mut default = None;
    for case in ast.nodes(stmt.cases(ast)) {
      if let Some(test) = case.test(ast) {
        if value.compare_compile_time_value(&self.value(test)?) {
          return Some(SwitchEntry::Case(case.node_id()));
        }
      } else {
        default = Some(case.node_id());
      }
    }
    Some(default.map_or(SwitchEntry::NoMatch, SwitchEntry::Case))
  }

  // Worklist order says nothing about execution order. Only an earlier
  // declaration in the same scope proves initialization. A switch may
  // jump past it, and a declaration after a jump never initializes.
  fn initialized(&self, symbol: SymbolId, scope: ScopeId, read: NodeId) -> bool {
    let Some(node) = self.candidates[symbol.index()] else {
      return false;
    };
    let ast = self.parser.ast.ast;
    let semantic = self.parser.ast.semantic;
    semantic.scope_of_symbol(symbol) == scope
      && ast.span(node).end <= ast.span(read).start
      && !matches!(
        ast.kind_data(semantic.scope(scope).node),
        NodeKindData::SwitchStatement(_)
      )
      && !matches!(self.plan.get(&node), Some(Action::Unreachable))
  }

  // This is stricter than module-side-effects analysis. Dropping a read
  // must preserve TDZ errors, coercions, getters and unresolved references.
  fn pure(&mut self, expr: Expr) -> bool {
    let ast = self.parser.ast.ast;
    let semantic = self.parser.ast.semantic;
    match ast.expr_data(expr) {
      ExprData::Function(_)
      | ExprData::ArrowFunctionExpression(_)
      | ExprData::RegExpLiteral(_)
      | ExprData::BigIntLiteral(_) => true,
      ExprData::IdentifierReference(id) => {
        if self
          .parser
          .ast
          .literals
          .is_some_and(|map| map.contains_key(&expr.node_id()))
        {
          return true;
        }
        let Some(reference) = semantic.reference_of(id.node_id()) else {
          return false;
        };
        let reference = semantic.reference(reference);
        let Some(symbol) = reference.symbol else {
          return false;
        };
        let flags = semantic.symbol(symbol).flags;
        if flags.intersects(SymbolFlags::PARAMETER | SymbolFlags::IMPORT) {
          return false;
        }
        if flags.intersects(SymbolFlags::FUNCTION | SymbolFlags::FUNCTION_SCOPED_VAR) {
          return true;
        }
        self.initialized(symbol, reference.scope, id.node_id())
      }
      ExprData::Class(class) => self.pure_class(class),
      ExprData::ArrayExpression(array) => ast
        .optional_nodes(array.elements(ast))
        .flatten()
        .all(|arg| matches!(ast.argument_data(arg), ArgumentData::Expr(value) if self.pure(value))),
      ExprData::ObjectExpression(object) => ast.nodes(object.properties(ast)).all(|item| {
        matches!(ast.object_property_kind_data(item), ObjectPropertyKindData::ObjectProperty(prop)
          if !prop.computed(ast) && self.pure(prop.value(ast)))
      }),
      ExprData::UnaryExpression(unary)
        if matches!(
          unary.operator(ast),
          UnaryOperator::Void | UnaryOperator::LogicalNot | UnaryOperator::Typeof
        ) =>
      {
        self.pure(unary.argument(ast))
      }
      ExprData::ConditionalExpression(expr) => match self.condition(expr.test(ast)) {
        Some(true) => self.pure(expr.consequent(ast)),
        Some(false) => self.pure(expr.alternate(ast)),
        None => {
          self.pure(expr.test(ast))
            && self.pure(expr.consequent(ast))
            && self.pure(expr.alternate(ast))
        }
      },
      ExprData::LogicalExpression(expr) => {
        self
          .logical_branch(expr)
          .is_some_and(|branch| !branch.keep_right)
          || self.pure(expr.left(ast)) && self.pure(expr.right(ast))
      }
      ExprData::SequenceExpression(seq) => {
        ast.nodes(seq.expressions(ast)).all(|item| self.pure(item))
      }
      ExprData::CallExpression(call) => {
        self.annotated_pure(expr, call.callee(ast), call.arguments(ast))
      }
      ExprData::NewExpression(call) => {
        self.annotated_pure(expr, call.callee(ast), call.arguments(ast))
      }
      _ => constant(self.parser.ast, expr) || self.value(expr).is_some(),
    }
  }

  fn annotated_pure(&mut self, expr: Expr, callee: Expr, args: SubRange<Argument>) -> bool {
    let ast = self.parser.ast.ast;
    let comments = self.parser.ast.comments;
    (has_pure_comment(comments, expr.span(ast).start)
      || has_pure_comment(comments, callee.span(ast).start))
      && ast
        .nodes(args)
        .all(|arg| matches!(ast.argument_data(arg), ArgumentData::Expr(value) if self.pure(value)))
  }

  fn pure_class(&mut self, class: Class) -> bool {
    let ast = self.parser.ast.ast;
    // Instance fields only run on construction. Heritage, computed keys and
    // static initialization run when evaluating the declaration.
    class.super_class(ast).is_none()
      && ast
        .nodes(class.body(ast).body(ast))
        .all(|member| match ast.class_element_data(member) {
          ClassElementData::MethodDefinition(method) => !method.computed(ast),
          ClassElementData::PropertyDefinition(prop) => {
            !prop.computed(ast)
              && (!prop.r#static(ast) || prop.value(ast).is_none_or(|v| self.pure(v)))
          }
          ClassElementData::StaticBlock(block) => block.body(ast).is_empty(),
          _ => false,
        })
  }
}

fn constant(parsed: &super::ParsedJavaScriptAst<'_>, expr: Expr) -> bool {
  let ast = parsed.ast;
  if parsed
    .literals
    .is_some_and(|map| map.contains_key(&expr.node_id()))
  {
    return true;
  }
  match ast.expr_data(expr) {
    ExprData::BooleanLiteral(_)
    | ExprData::StringLiteral(_)
    | ExprData::NumericLiteral(_)
    | ExprData::NullLiteral(_) => true,
    ExprData::UnaryExpression(unary) => {
      unary.operator(ast) != UnaryOperator::Delete && constant(parsed, unary.argument(ast))
    }
    ExprData::BinaryExpression(binary) => {
      !matches!(
        binary.operator(ast),
        BinaryOperator::In | BinaryOperator::Instanceof
      ) && constant(parsed, binary.left(ast))
        && constant(parsed, binary.right(ast))
    }
    _ => false,
  }
}

impl<'a> Visit<'a> for Analysis<'_, 'a> {
  fn ast(&self) -> &Ast<'a> {
    self.parser.ast.ast
  }

  fn visit_stmt(&mut self, stmt: Stmt) {
    let ast = self.parser.ast.ast;
    match ast.kind_data(stmt.node_id()) {
      NodeKindData::Function(f) if let Some(id) = f.id(ast) => {
        self.declaration(f.node_id(), id, |this| f.visit_children_with(this));
      }
      NodeKindData::Class(class)
        if let Some(id) = class.id(ast)
          && self.pure_class(class) =>
      {
        self.declaration(class.node_id(), id, |this| class.visit_children_with(this));
      }
      // Only statement declarations are editable. Never remove a for-in/of
      // binding, a resource declaration, or a destructuring operation.
      NodeKindData::VariableDeclaration(decl)
        if matches!(
          decl.kind(ast),
          VariableKind::Const | VariableKind::Let | VariableKind::Var
        ) =>
      {
        for item in ast.nodes(decl.declarators(ast)) {
          if let Some(id) = item.id(ast).as_binding_identifier(ast)
            && item.init(ast).is_none_or(|init| self.pure(init))
          {
            self.declaration(item.node_id(), id, |this| item.visit_children_with(this));
          } else {
            item.visit_children_with(self);
          }
        }
      }
      NodeKindData::ExpressionStatement(statement) if self.pure(statement.expression(ast)) => {
        self.plan.insert(stmt.node_id(), Action::Remove);
      }
      _ => stmt.visit_children_with(self),
    }
  }

  fn visit_identifier_reference(&mut self, id: IdentifierReference) {
    self.reference(id.node_id());
  }
  fn visit_jsx_identifier(&mut self, id: JsxIdentifier) {
    self.reference(id.node_id());
  }
  fn visit_export_specifier(&mut self, specifier: ExportSpecifier) {
    self.reference(specifier.local(self.parser.ast.ast).node_id());
  }

  fn visit_call_expression(&mut self, call: CallExpression) {
    let ast = self.parser.ast.ast;
    if !call.optional(ast)
      && let Some(id) = call.callee(ast).as_identifier_reference(ast)
      && ast.get_utf8(id.name(ast)) == "eval"
      && let Some(reference) = self.parser.ast.semantic.reference_of(id.node_id())
    {
      self.observe_scope(self.parser.ast.semantic.reference(reference).scope);
    }
    call.visit_children_with(self);
  }

  // ConstPlugin emits the corresponding edits, including hoisted var names.
  fn visit_if_statement(&mut self, stmt: IfStatement) {
    let ast = self.parser.ast.ast;
    match self.condition(stmt.test(ast)) {
      Some(true) => stmt.consequent(ast).visit_with(self),
      Some(false) => stmt.alternate(ast).visit_with(self),
      None => stmt.visit_children_with(self),
    }
  }

  fn visit_conditional_expression(&mut self, expr: ConditionalExpression) {
    let ast = self.parser.ast.ast;
    match self.condition(expr.test(ast)) {
      Some(true) => expr.consequent(ast).visit_with(self),
      Some(false) => expr.alternate(ast).visit_with(self),
      None => expr.visit_children_with(self),
    }
  }

  fn visit_logical_expression(&mut self, expr: LogicalExpression) {
    let ast = self.parser.ast.ast;
    let branch = self.logical_branch(expr);
    if branch.is_none_or(|b| !b.replace_left) {
      expr.left(ast).visit_with(self);
    }
    if branch.is_none_or(|b| b.keep_right) {
      expr.right(ast).visit_with(self);
    }
  }

  fn visit_while_statement(&mut self, stmt: WhileStatement) {
    let ast = self.parser.ast.ast;
    if self.value(stmt.test(ast)).and_then(|v| v.as_bool()) == Some(false) {
      self.plan.insert(stmt.node_id(), Action::SkipLoop);
    } else {
      stmt.visit_children_with(self);
    }
  }

  fn visit_for_statement(&mut self, stmt: ForStatement) {
    let ast = self.parser.ast.ast;
    if let Some(test) = stmt.test(ast)
      && self.value(test).and_then(|v| v.as_bool()) == Some(false)
    {
      self.plan.insert(stmt.node_id(), Action::SkipLoop);
      stmt.init(ast).visit_with(self);
    } else {
      stmt.visit_children_with(self);
    }
  }

  fn visit_function_body(&mut self, body: FunctionBody) {
    self.statements(body.body(self.parser.ast.ast), true);
  }

  fn visit_block_statement(&mut self, block: BlockStatement) {
    if !self.statements(block.body(self.parser.ast.ast), true) {
      self.plan.insert(block.node_id(), Action::Exits);
    }
  }

  fn visit_switch_statement(&mut self, stmt: SwitchStatement) {
    let ast = self.parser.ast.ast;
    let entry = self.switch_entry(stmt);
    // Case tests stop at the first match, even when execution falls through.
    // Entering the default arm requires testing every other arm first.
    stmt.discriminant(ast).visit_with(self);
    let mut fallthrough = false;
    let mut matched = false;
    for case in ast.nodes(stmt.cases(ast)) {
      if let Some(test) = case.test(ast) {
        if matched {
          self.plan.insert(case.node_id(), Action::SkipCaseTest);
        } else {
          test.visit_with(self);
          matched = matches!(entry, Some(SwitchEntry::Case(id)) if id == case.node_id());
        }
      }
      let reachable = fallthrough
        || entry.is_none()
        || matches!(entry, Some(SwitchEntry::Case(id)) if id == case.node_id());
      fallthrough = self.statements(case.consequent(ast), reachable);
    }
  }
}
