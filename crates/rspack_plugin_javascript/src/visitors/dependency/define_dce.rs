use std::sync::Arc;

use rspack_util::swc::AstSubRangeExt;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{
  ArrowFunctionExpression, Ast, BinaryOperator, BindingPatternData, ConditionalExpression, Expr,
  ExprData, Function, FunctionType, GetSpan, IfStatement, LogicalExpression, LogicalOperator,
  NodeId, NodeKindData, Program, PropertyKeyData, Span, Stmt, StmtData, SubRange, SymbolId,
  UnaryOperator, Visit, VisitWith, WithStatement,
};
use swc_next_ecma_semantic::{Semantic, SymbolFlags, scope::ScopeKind};

use crate::define_plugin::{DefineLiteral, DefinedValue, WalkData};

#[derive(Debug, Default)]
pub struct DefineDce {
  conditions: FxHashMap<NodeId, DefineLiteral>,
  dead_functions: FxHashSet<NodeId>,
  value_dependencies: Vec<(String, String)>,
}

impl DefineDce {
  pub fn analyze(
    source: &str,
    ast: &Ast<'_>,
    semantic: &Semantic<'_>,
    program: Program,
    defines: &[Arc<WalkData>],
    remove_functions: bool,
  ) -> Option<Self> {
    if defines.is_empty() {
      return None;
    }
    let occurrences = collect_occurrences(source, ast, semantic, defines);
    if occurrences.is_empty() {
      return None;
    }
    let mut analyzer = Analyzer {
      ast,
      semantic,
      defines,
      occurrences: &occurrences,
      conditions: FxHashMap::default(),
      dead: Vec::new(),
      value_dependencies: Vec::new(),
      function_depth: 0,
      bailout: false,
    };
    program.visit_with(&mut analyzer);
    let Analyzer {
      conditions,
      dead,
      value_dependencies,
      bailout,
      ..
    } = analyzer;
    if bailout || conditions.is_empty() {
      return None;
    }
    let dead_functions = if remove_functions && !dead.is_empty() {
      DeadFunctions::new(ast, semantic, defines, dead).collect()
    } else {
      FxHashSet::default()
    };
    Some(Self {
      conditions,
      dead_functions,
      value_dependencies,
    })
  }

  pub fn condition(&self, node: NodeId) -> Option<&DefineLiteral> {
    self.conditions.get(&node)
  }

  pub fn is_dead_function(&self, node: NodeId) -> bool {
    self.dead_functions.contains(&node)
  }

  pub fn take_value_dependencies(&mut self) -> Vec<(String, String)> {
    std::mem::take(&mut self.value_dependencies)
  }
}

fn collect_occurrences(
  source: &str,
  ast: &Ast<'_>,
  semantic: &Semantic<'_>,
  defines: &[Arc<WalkData>],
) -> Vec<u32> {
  let mut occurrences = Vec::new();
  for entry in semantic.iter_references() {
    let reference = entry.reference;
    if reference.symbol.is_some() {
      continue;
    }
    let name = ast.get_utf8(reference.name);
    if defines.iter().any(|data| data.literal_roots.contains(name)) {
      occurrences.push(ast.span(reference.node).start);
    }
  }
  if defines.iter().any(|data| data.literal_import_meta) {
    occurrences.extend(
      memchr::memmem::find_iter(source.as_bytes(), b"import.meta").map(|index| index as u32),
    );
  }
  if !occurrences.is_sorted() {
    occurrences.sort_unstable();
  }
  occurrences
}

struct Analyzer<'s, 'a> {
  ast: &'s Ast<'a>,
  semantic: &'s Semantic<'a>,
  defines: &'s [Arc<WalkData>],
  occurrences: &'s [u32],
  conditions: FxHashMap<NodeId, DefineLiteral>,
  dead: Vec<Span>,
  value_dependencies: Vec<(String, String)>,
  function_depth: u32,
  bailout: bool,
}

impl Analyzer<'_, '_> {
  fn touches(&self, span: Span) -> bool {
    let index = self
      .occurrences
      .partition_point(|&position| position < span.start);
    self
      .occurrences
      .get(index)
      .is_some_and(|&position| position < span.end)
  }

  fn lookup(&mut self, key: &str) -> Option<DefineLiteral> {
    for data in self.defines {
      if let Some(value) = data.defined_value(key) {
        self.value_dependencies.extend(data.value_dependency(key));
        return match value {
          DefinedValue::Literal(literal) => Some(literal.clone()),
          DefinedValue::Opaque => None,
        };
      }
    }
    (key == "undefined").then_some(DefineLiteral::Undefined)
  }

  fn lookup_typeof(&mut self, key: &str) -> Option<DefineLiteral> {
    for data in self.defines {
      if let Some(value) = data.defined_typeof(key) {
        self.value_dependencies.extend(data.value_dependency(key));
        return value;
      }
    }
    (key == "undefined").then(|| DefineLiteral::String("undefined".into()))
  }

  fn free_name(&self, expr: Expr) -> Option<String> {
    let ast = self.ast;
    match ast.expr_data(expr) {
      ExprData::IdentifierReference(identifier) => {
        let reference = self.semantic.reference_of(identifier.node_id())?;
        if self.semantic.reference(reference).symbol.is_some() {
          return None;
        }
        Some(ast.get_utf8(identifier.name(ast)).to_string())
      }
      ExprData::MetaProperty(meta) => (ast.get_utf8(meta.meta(ast).name(ast)) == "import"
        && ast.get_utf8(meta.property(ast).name(ast)) == "meta")
        .then(|| "import.meta".to_string()),
      ExprData::MemberExpression(member) => {
        if member.optional(ast) {
          return None;
        }
        let property = match ast.property_key_data(member.property(ast)) {
          PropertyKeyData::IdentifierName(name) if !member.computed(ast) => {
            ast.get_utf8(name.name(ast)).to_string()
          }
          PropertyKeyData::Expr(property) if member.computed(ast) => {
            match ast.expr_data(property) {
              ExprData::StringLiteral(string) => {
                std::str::from_utf8(ast.get_wtf8(string.value(ast)).as_bytes())
                  .ok()?
                  .to_string()
              }
              _ => return None,
            }
          }
          _ => return None,
        };
        let mut object = self.free_name(member.object(ast))?;
        object.push('.');
        object.push_str(&property);
        Some(object)
      }
      _ => None,
    }
  }

  fn evaluate(&mut self, expr: Expr) -> Option<DefineLiteral> {
    let ast = self.ast;
    match ast.expr_data(expr) {
      ExprData::StringLiteral(string) => {
        std::str::from_utf8(ast.get_wtf8(string.value(ast)).as_bytes())
          .ok()
          .map(|value| DefineLiteral::String(value.into()))
      }
      ExprData::NumericLiteral(number) => Some(DefineLiteral::Number(number.value(ast))),
      ExprData::BooleanLiteral(boolean) => Some(DefineLiteral::Bool(boolean.value(ast))),
      ExprData::NullLiteral(_) => Some(DefineLiteral::Null),
      ExprData::IdentifierReference(_)
      | ExprData::MemberExpression(_)
      | ExprData::MetaProperty(_) => {
        let key = self.free_name(expr)?;
        self.lookup(&key)
      }
      ExprData::UnaryExpression(unary) => {
        let argument = unary.argument(ast);
        match unary.operator(ast) {
          UnaryOperator::LogicalNot => self
            .evaluate(argument)
            .map(|value| DefineLiteral::Bool(!value.truthy())),
          UnaryOperator::Void => self.evaluate(argument).map(|_| DefineLiteral::Undefined),
          UnaryOperator::Negate => match self.evaluate(argument)? {
            DefineLiteral::Number(value) => Some(DefineLiteral::Number(-value)),
            _ => None,
          },
          UnaryOperator::Typeof => match self.free_name(argument) {
            Some(key) => self.lookup_typeof(&key),
            None => self
              .evaluate(argument)
              .map(|value| DefineLiteral::String(value.type_of().into())),
          },
          _ => None,
        }
      }
      ExprData::BinaryExpression(binary) => {
        let operator = binary.operator(ast);
        if !matches!(
          operator,
          BinaryOperator::StrictEqual
            | BinaryOperator::StrictNotEqual
            | BinaryOperator::Equal
            | BinaryOperator::NotEqual
        ) {
          return None;
        }
        let left = self.evaluate(binary.left(ast))?;
        let right = self.evaluate(binary.right(ast))?;
        let equals = match operator {
          BinaryOperator::StrictEqual | BinaryOperator::StrictNotEqual => {
            left.strict_equals(&right)
          }
          _ => left.loose_equals(&right)?,
        };
        let negate = matches!(
          operator,
          BinaryOperator::StrictNotEqual | BinaryOperator::NotEqual
        );
        Some(DefineLiteral::Bool(equals != negate))
      }
      ExprData::LogicalExpression(logical) => {
        let left = self.evaluate(logical.left(ast))?;
        let take_right = match logical.operator(ast) {
          LogicalOperator::And => left.truthy(),
          LogicalOperator::Or => !left.truthy(),
          LogicalOperator::NullishCoalescing => left.nullish(),
        };
        if take_right {
          self.evaluate(logical.right(ast))
        } else {
          Some(left)
        }
      }
      _ => None,
    }
  }

  fn terminates(&self, stmt: Stmt) -> bool {
    let ast = self.ast;
    match ast.stmt_data(stmt) {
      StmtData::ReturnStatement(_) | StmtData::ThrowStatement(_) => true,
      StmtData::BlockStatement(block) if self.touches(stmt.span(ast)) => {
        ast.nodes(block.body(ast)).any(|stmt| self.terminates(stmt))
      }
      StmtData::IfStatement(statement) if self.touches(stmt.span(ast)) => {
        let consequent = statement.consequent(ast);
        let alternate = statement.alternate(ast);
        match self.conditions.get(&statement.test(ast).node_id()) {
          Some(value) if value.truthy() => self.terminates(consequent),
          Some(_) => alternate.is_some_and(|alternate| self.terminates(alternate)),
          None => alternate
            .is_some_and(|alternate| self.terminates(consequent) && self.terminates(alternate)),
        }
      }
      _ => false,
    }
  }
}

impl<'a> Visit<'a> for Analyzer<'_, 'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn visit_stmt(&mut self, node: Stmt) {
    if !self.bailout && self.touches(node.span(self.ast)) {
      node.visit_children_with(self);
    }
  }

  fn visit_expr(&mut self, node: Expr) {
    if !self.bailout && self.touches(node.span(self.ast)) {
      node.visit_children_with(self);
    }
  }

  fn visit_stmts(&mut self, node: SubRange<Stmt>) {
    let ast = self.ast;
    let mut terminated = false;
    for stmt in ast.nodes(node) {
      if terminated {
        if !matches!(ast.kind_data(stmt.node_id()), NodeKindData::Function(_)) {
          self.dead.push(stmt.span(ast));
        }
        continue;
      }
      self.visit_stmt(stmt);
      terminated = self.function_depth > 0 && self.terminates(stmt);
    }
  }

  fn visit_if_statement(&mut self, node: IfStatement) {
    let ast = self.ast;
    let test = node.test(ast);
    let Some(value) = self.evaluate(test) else {
      node.visit_children_with(self);
      return;
    };
    let consequent = node.consequent(ast);
    let alternate = node.alternate(ast);
    let (live, dead) = if value.truthy() {
      (Some(consequent), alternate)
    } else {
      (alternate, Some(consequent))
    };
    self.conditions.insert(test.node_id(), value);
    self.dead.push(test.span(ast));
    if let Some(dead) = dead {
      self.dead.push(dead.span(ast));
    }
    if let Some(live) = live {
      self.visit_stmt(live);
    }
  }

  fn visit_conditional_expression(&mut self, node: ConditionalExpression) {
    let ast = self.ast;
    let test = node.test(ast);
    let Some(value) = self.evaluate(test) else {
      node.visit_children_with(self);
      return;
    };
    let (live, dead) = if value.truthy() {
      (node.consequent(ast), node.alternate(ast))
    } else {
      (node.alternate(ast), node.consequent(ast))
    };
    self.conditions.insert(test.node_id(), value);
    self.dead.push(test.span(ast));
    self.dead.push(dead.span(ast));
    self.visit_expr(live);
  }

  fn visit_logical_expression(&mut self, node: LogicalExpression) {
    let ast = self.ast;
    let left = node.left(ast);
    let Some(value) = self.evaluate(left) else {
      node.visit_children_with(self);
      return;
    };
    let keep_right = match node.operator(ast) {
      LogicalOperator::And => value.truthy(),
      LogicalOperator::Or => !value.truthy(),
      LogicalOperator::NullishCoalescing => value.nullish(),
    };
    self.conditions.insert(left.node_id(), value);
    self.dead.push(left.span(ast));
    let right = node.right(ast);
    if keep_right {
      self.visit_expr(right);
    } else {
      self.dead.push(right.span(ast));
    }
  }

  fn visit_with_statement(&mut self, _node: WithStatement) {
    self.bailout = true;
  }

  fn visit_function(&mut self, node: Function) {
    self.function_depth += 1;
    node.visit_children_with(self);
    self.function_depth -= 1;
  }

  fn visit_arrow_function_expression(&mut self, node: ArrowFunctionExpression) {
    self.function_depth += 1;
    node.visit_children_with(self);
    self.function_depth -= 1;
  }
}

#[derive(Clone, Copy)]
struct Target {
  node: NodeId,
  span: Span,
}

struct DeadFunctions<'s, 'a> {
  ast: &'s Ast<'a>,
  semantic: &'s Semantic<'a>,
  defines: &'s [Arc<WalkData>],
  dead: Vec<Span>,
}

impl<'s, 'a> DeadFunctions<'s, 'a> {
  fn new(
    ast: &'s Ast<'a>,
    semantic: &'s Semantic<'a>,
    defines: &'s [Arc<WalkData>],
    dead: Vec<Span>,
  ) -> Self {
    Self {
      ast,
      semantic,
      defines,
      dead: merge_spans(dead),
    }
  }

  fn collect(self) -> FxHashSet<NodeId> {
    if self
      .defines
      .iter()
      .any(|data| data.opaque_names.is_unbounded())
      || !self.semantic.jsx_usages().is_empty()
    {
      return FxHashSet::default();
    }
    let mut references = Vec::new();
    for entry in self.semantic.iter_references() {
      let reference = entry.reference;
      let position = self.ast.span(reference.node).start;
      match reference.symbol {
        Some(symbol) if !reference.flags.is_uncertain() => references.push((position, symbol)),
        Some(_) => {}
        None if self.ast.get_utf8(reference.name) == "eval" => return FxHashSet::default(),
        None => {}
      }
    }
    if !references.is_sorted_by_key(|(position, _)| *position) {
      references.sort_unstable_by_key(|(position, _)| *position);
    }
    let mut pending: Vec<SymbolId> = references
      .iter()
      .filter(|(position, _)| covers(&self.dead, *position))
      .map(|(_, symbol)| *symbol)
      .collect();
    if pending.is_empty() {
      return FxHashSet::default();
    }
    let targets = self.collect_targets();
    let mut seen = FxHashSet::default();
    let mut candidates: Vec<(SymbolId, Target)> = Vec::new();
    while let Some(symbol) = pending.pop() {
      if !seen.insert(symbol) {
        continue;
      }
      let Some(target) = targets.get(&symbol).copied() else {
        continue;
      };
      if !self.is_removable(symbol) {
        continue;
      }
      candidates.push((symbol, target));
      let start = references.partition_point(|(position, _)| *position < target.span.start);
      pending.extend(
        references[start..]
          .iter()
          .take_while(|(position, _)| *position < target.span.end)
          .map(|(_, symbol)| *symbol),
      );
    }
    let owners = Owners::new(&candidates);
    let mut edges = vec![Vec::new(); candidates.len()];
    let mut live = vec![false; candidates.len()];
    let mut queue = Vec::new();
    for (index, (symbol, _)) in candidates.iter().enumerate() {
      for reference in self.semantic.uses(*symbol) {
        let position = self
          .ast
          .span(self.semantic.reference(*reference).node)
          .start;
        if covers(&self.dead, position) {
          continue;
        }
        match owners.innermost(&candidates, position) {
          Some(owner) => edges[owner].push(index),
          None if !live[index] => {
            live[index] = true;
            queue.push(index);
          }
          None => {}
        }
      }
    }
    while let Some(owner) = queue.pop() {
      for index in std::mem::take(&mut edges[owner]) {
        if !live[index] {
          live[index] = true;
          queue.push(index);
        }
      }
    }
    candidates
      .iter()
      .zip(live)
      .filter(|(_, live)| !live)
      .map(|((_, target), _)| target.node)
      .collect()
  }

  fn is_removable(&self, symbol: SymbolId) -> bool {
    let semantic = self.semantic;
    let data = semantic.symbol(symbol);
    let allowed = SymbolFlags::FUNCTION
      | SymbolFlags::FUNCTION_IMPLEMENTATION
      | SymbolFlags::NON_ANNEX_B_FUNCTION
      | SymbolFlags::FUNCTION_SCOPED_VAR
      | SymbolFlags::BLOCK_SCOPED_VAR
      | SymbolFlags::CONST_VAR;
    if !allowed.contains(data.flags) {
      return false;
    }
    if semantic.declarations(symbol).len() != 1 || semantic.linked_symbols(symbol).nth(1).is_some()
    {
      return false;
    }
    if data.flags.contains(SymbolFlags::FUNCTION) {
      let declaration = semantic.declaration(data.declaration);
      if !matches!(
        semantic.scope(declaration.scope).kind,
        ScopeKind::Global | ScopeKind::Module | ScopeKind::Function
      ) {
        return false;
      }
    }
    let name = self.ast.get_wtf8(data.name);
    let Ok(name) = std::str::from_utf8(name.as_bytes()) else {
      return false;
    };
    !self
      .defines
      .iter()
      .any(|data| data.opaque_names.contains(name))
  }

  fn collect_targets(&self) -> FxHashMap<SymbolId, Target> {
    let ast = self.ast;
    let mut targets = FxHashMap::default();
    for index in 0..ast.node_count() {
      let node = NodeId::from_raw_unchecked(index as u32);
      match ast.kind_data(node) {
        NodeKindData::Function(function)
          if function.function_type(ast) == FunctionType::FunctionDeclaration =>
        {
          if let Some(identifier) = function.id(ast)
            && let Some(symbol) = self.semantic.symbol_of(identifier.node_id())
          {
            targets.insert(
              symbol,
              Target {
                node: function.node_id(),
                span: ast.span(node),
              },
            );
          }
        }
        NodeKindData::VariableDeclarator(declarator) => {
          let Some(init) = declarator.init(ast) else {
            continue;
          };
          if !matches!(
            ast.expr_data(init),
            ExprData::Function(_) | ExprData::ArrowFunctionExpression(_)
          ) {
            continue;
          }
          if let BindingPatternData::BindingIdentifier(identifier) =
            ast.binding_pattern_data(declarator.id(ast))
            && let Some(symbol) = self.semantic.symbol_of(identifier.node_id())
          {
            targets.insert(
              symbol,
              Target {
                node: init.node_id(),
                span: init.span(ast),
              },
            );
          }
        }
        _ => {}
      }
    }
    targets
  }
}

struct Owners {
  order: Vec<usize>,
  starts: Vec<u32>,
  parents: Vec<Option<usize>>,
}

impl Owners {
  fn new(candidates: &[(SymbolId, Target)]) -> Self {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_unstable_by_key(|&index| candidates[index].1.span.start);
    let mut parents = vec![None; candidates.len()];
    let mut stack: Vec<usize> = Vec::new();
    for &index in &order {
      let span = candidates[index].1.span;
      while stack
        .last()
        .is_some_and(|&top| candidates[top].1.span.end <= span.start)
      {
        stack.pop();
      }
      parents[index] = stack.last().copied();
      stack.push(index);
    }
    let starts = order
      .iter()
      .map(|&index| candidates[index].1.span.start)
      .collect();
    Self {
      order,
      starts,
      parents,
    }
  }

  fn innermost(&self, candidates: &[(SymbolId, Target)], position: u32) -> Option<usize> {
    let index = self.starts.partition_point(|&start| start <= position);
    let mut current = self.order.get(index.checked_sub(1)?).copied();
    while let Some(owner) = current {
      if position < candidates[owner].1.span.end {
        return Some(owner);
      }
      current = self.parents[owner];
    }
    None
  }
}

fn merge_spans(mut spans: Vec<Span>) -> Vec<Span> {
  spans.sort_unstable_by_key(|span| span.start);
  let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
  for span in spans {
    match merged.last_mut() {
      Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
      _ => merged.push(span),
    }
  }
  merged
}

fn covers(spans: &[Span], position: u32) -> bool {
  let index = spans.partition_point(|span| span.end <= position);
  spans.get(index).is_some_and(|span| span.start <= position)
}
