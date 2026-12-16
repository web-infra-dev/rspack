use std::sync::Arc;

use rspack_util::swc::AstSubRangeExt;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{
  ArrowFunctionExpression, Ast, BinaryOperator, BindingPatternData, BlockStatement,
  ConditionalExpression, Expr, ExprData, Function, FunctionType, GetSpan, IfStatement,
  LogicalExpression, LogicalOperator, NodeId, NodeKind, NodeKindData, Program, PropertyKeyData,
  Span, Stmt, StmtData, SubRange, SymbolId, TryStatement, UnaryOperator, Visit, VisitWith,
};
use swc_next_ecma_semantic::{Semantic, SymbolFlags, scope::ScopeKind};

use crate::define_plugin::{DefineLiteral, DefinedValue, WalkData};

#[derive(Debug, Default)]
pub struct DeadCode {
  conditions: FxHashMap<NodeId, DefineLiteral>,
  dead_functions: FxHashSet<NodeId>,
  value_dependencies: Vec<(String, String)>,
}

impl DeadCode {
  pub fn analyze(
    ast: &Ast<'_>,
    semantic: &Semantic<'_>,
    program: Program,
    defines: &[Arc<WalkData>],
    fold_constants: bool,
    remove_functions: bool,
  ) -> Option<Self> {
    let mut analyzer = Analyzer {
      ast,
      semantic,
      defines,
      fold_constants,
      sites: Vec::new(),
      has_with: false,
      conditions: FxHashMap::default(),
      constants: FxHashMap::default(),
      dead: Vec::new(),
      value_dependencies: Vec::new(),
      function_depth: 0,
      recording: false,
    };
    analyzer.collect_sites();
    if analyzer.has_with || analyzer.sites.is_empty() {
      return None;
    }
    analyzer.recording = true;
    program.visit_with(&mut analyzer);
    let Analyzer {
      conditions,
      dead,
      value_dependencies,
      ..
    } = analyzer;
    let dead_functions = if remove_functions && !dead.is_empty() {
      DeadFunctions::new(ast, semantic, defines, dead).collect()
    } else {
      FxHashSet::default()
    };
    if conditions.is_empty() && dead_functions.is_empty() {
      return None;
    }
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

fn candidate_bit(kind: NodeKind) -> u16 {
  let kind = kind as u8;
  u16::from(kind == NodeKind::IfStatement as u8)
    | u16::from(kind == NodeKind::ConditionalExpression as u8)
    | u16::from(kind == NodeKind::LogicalExpression as u8)
    | u16::from(kind == NodeKind::ReturnStatement as u8)
    | u16::from(kind == NodeKind::ThrowStatement as u8)
    | u16::from(kind == NodeKind::BreakStatement as u8)
    | u16::from(kind == NodeKind::ContinueStatement as u8)
    | u16::from(kind == NodeKind::TryStatement as u8)
    | u16::from(kind == NodeKind::WithStatement as u8)
}

fn is_terminator(kind: NodeKind) -> bool {
  matches!(
    kind,
    NodeKind::ReturnStatement
      | NodeKind::ThrowStatement
      | NodeKind::BreakStatement
      | NodeKind::ContinueStatement
  )
}

const CONSTANT_SCAN: usize = 32;

fn is_literal(kind: NodeKind) -> bool {
  matches!(
    kind,
    NodeKind::StringLiteral
      | NodeKind::NumericLiteral
      | NodeKind::BooleanLiteral
      | NodeKind::NullLiteral
  )
}

#[inline]
fn evaluable(kind: NodeKind) -> bool {
  matches!(
    kind,
    NodeKind::StringLiteral
      | NodeKind::NumericLiteral
      | NodeKind::BooleanLiteral
      | NodeKind::NullLiteral
      | NodeKind::IdentifierReference
      | NodeKind::MemberExpression
      | NodeKind::MetaProperty
      | NodeKind::UnaryExpression
      | NodeKind::BinaryExpression
      | NodeKind::LogicalExpression
  )
}

fn target_bit(kind: NodeKind) -> u16 {
  let kind = kind as u8;
  u16::from(kind == NodeKind::Function as u8)
    | u16::from(kind == NodeKind::ArrowFunctionExpression as u8)
}

fn nodes_matching(kinds: &[NodeKind], bit: impl Fn(NodeKind) -> u16) -> Vec<u32> {
  let mut nodes = Vec::new();
  let (chunks, remainder) = kinds.as_chunks::<16>();
  let mut base = 0u32;
  for chunk in chunks {
    let mut mask = 0u16;
    for (offset, kind) in chunk.iter().enumerate() {
      mask |= bit(*kind) << offset;
    }
    while mask != 0 {
      nodes.push(base + mask.trailing_zeros());
      mask &= mask - 1;
    }
    base += 16;
  }
  for (offset, kind) in remainder.iter().enumerate() {
    if bit(*kind) != 0 {
      nodes.push(base + offset as u32);
    }
  }
  nodes
}

#[inline]
fn followed_by_sibling(ast: &Ast<'_>, kinds: &[NodeKind], index: usize) -> bool {
  let parent_follows = kinds.get(index + 1).is_none_or(|next| {
    matches!(
      next,
      NodeKind::Program
        | NodeKind::FunctionBody
        | NodeKind::BlockStatement
        | NodeKind::SwitchCase
        | NodeKind::IfStatement
        | NodeKind::LabeledStatement
        | NodeKind::WhileStatement
        | NodeKind::DoWhileStatement
        | NodeKind::ForStatement
        | NodeKind::ForInStatement
        | NodeKind::ForOfStatement
        | NodeKind::WithStatement
        | NodeKind::StaticBlock
    )
  });
  !parent_follows
    && !followed_by_else(
      ast.source(),
      ast.span(NodeId::from_raw_unchecked(index as u32)).end,
    )
}

#[inline(never)]
fn followed_by_else(source: &str, end: u32) -> bool {
  let mut rest = source.as_bytes().get(end as usize..).unwrap_or_default();
  loop {
    rest = rest.trim_ascii_start();
    if let Some(comment) = rest.strip_prefix(b"//") {
      let Some(line) = comment
        .iter()
        .position(|&byte| byte == b'\n' || byte == b'\r')
      else {
        return false;
      };
      rest = &comment[line..];
    } else if let Some(comment) = rest.strip_prefix(b"/*") {
      let Some(close) = comment.windows(2).position(|pair| pair == b"*/") else {
        return false;
      };
      rest = &comment[close + 2..];
    } else {
      break;
    }
  }
  rest.strip_prefix(b"else").is_some_and(|after| {
    after
      .first()
      .is_none_or(|&byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | 0x80..)))
  })
}

struct Analyzer<'s, 'a> {
  ast: &'s Ast<'a>,
  semantic: &'s Semantic<'a>,
  defines: &'s [Arc<WalkData>],
  fold_constants: bool,
  sites: Vec<Mark>,
  has_with: bool,
  conditions: FxHashMap<NodeId, DefineLiteral>,
  constants: FxHashMap<SymbolId, Option<Constant>>,
  dead: Vec<Dead>,
  value_dependencies: Vec<(String, String)>,
  function_depth: u32,
  recording: bool,
}

impl Analyzer<'_, '_> {
  fn collect_sites(&mut self) {
    let ast = self.ast;
    let kinds = &ast.node_kinds().raw;
    for index in nodes_matching(kinds, candidate_bit) {
      let node = NodeId::from_raw_unchecked(index);
      let kind = kinds[index as usize];
      let is_site = if is_terminator(kind) {
        followed_by_sibling(ast, kinds, index as usize)
      } else {
        match ast.kind_data(node) {
          NodeKindData::IfStatement(statement) => {
            self.is_constant(statement.test(ast))
              || (statement.alternate(ast).is_some()
                && followed_by_sibling(ast, kinds, index as usize)
                && self.if_terminates(statement))
          }
          NodeKindData::TryStatement(statement) => {
            followed_by_sibling(ast, kinds, index as usize) && self.try_terminates(statement)
          }
          NodeKindData::ConditionalExpression(expression) => self.is_constant(expression.test(ast)),
          NodeKindData::LogicalExpression(expression) => self.is_constant(expression.left(ast)),
          NodeKindData::WithStatement(_) => {
            self.has_with = true;
            return;
          }
          _ => false,
        }
      };
      if is_site {
        self.sites.push(Mark {
          index,
          start: ast.span(node).start,
        });
      }
    }
  }

  fn is_constant(&mut self, expr: Expr) -> bool {
    let kind = self.ast.node_kind(expr.node_id());
    kind != NodeKind::LogicalExpression && evaluable(kind) && self.evaluate(expr).is_some()
  }

  fn touches(&self, node: NodeId) -> bool {
    contains_mark(&self.sites, node, self.ast.span(node).start)
  }

  fn lookup(&mut self, key: &str) -> Option<DefineLiteral> {
    for data in self.defines {
      if let Some(value) = data.defined_value(key) {
        if self.recording {
          self.value_dependencies.extend(data.value_dependency(key));
        }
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
        if self.recording {
          self.value_dependencies.extend(data.value_dependency(key));
        }
        return value;
      }
    }
    (key == "undefined").then(|| DefineLiteral::String("undefined".into()))
  }

  fn has_root(&self, name: &str) -> bool {
    self.defines.iter().any(|data| data.has_root(name))
  }

  fn free_name(&self, expr: Expr) -> Option<String> {
    let ast = self.ast;
    let mut root = expr;
    while let ExprData::MemberExpression(member) = ast.expr_data(root) {
      root = member.object(ast);
    }
    let root_name = match ast.expr_data(root) {
      ExprData::IdentifierReference(identifier) => ast.get_utf8(identifier.name(ast)),
      ExprData::MetaProperty(_) => "import",
      _ => return None,
    };
    if (root != expr || root_name != "undefined") && !self.has_root(root_name) {
      return None;
    }
    self.build_name(expr)
  }

  fn build_name(&self, expr: Expr) -> Option<String> {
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
            ast.get_utf8(name.name(ast))
          }
          PropertyKeyData::Expr(property) if member.computed(ast) => {
            match ast.expr_data(property) {
              ExprData::StringLiteral(string) => {
                std::str::from_utf8(ast.get_wtf8(string.value(ast)).as_bytes()).ok()?
              }
              _ => return None,
            }
          }
          _ => return None,
        };
        let mut object = self.build_name(member.object(ast))?;
        object.push('.');
        object.push_str(property);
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
      ExprData::IdentifierReference(identifier) => {
        let name = ast.get_utf8(identifier.name(ast));
        let free = name == "undefined" || self.has_root(name);
        if !free && !self.fold_constants {
          return None;
        }
        let reference = self.semantic.reference_of(identifier.node_id())?;
        let reference = self.semantic.reference(reference);
        match reference.symbol {
          None if free => self.lookup(name),
          Some(symbol) if self.fold_constants && !reference.flags.is_uncertain() => {
            self.constant(symbol, identifier.node_id())
          }
          _ => None,
        }
      }
      ExprData::MemberExpression(_) | ExprData::MetaProperty(_) => {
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
        let (left, right) = (binary.left(ast), binary.right(ast));
        let (left, right) = if is_literal(ast.node_kind(left.node_id())) {
          let right = self.evaluate(right)?;
          (self.evaluate(left)?, right)
        } else {
          let left = self.evaluate(left)?;
          (left, self.evaluate(right)?)
        };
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

  fn constant(&mut self, symbol: SymbolId, node: NodeId) -> Option<DefineLiteral> {
    if !self
      .semantic
      .symbol(symbol)
      .flags
      .contains(SymbolFlags::CONST_VAR)
    {
      return None;
    }
    if !self.constants.contains_key(&symbol) {
      self.constants.insert(symbol, None);
      let constant = self.evaluate_constant(symbol);
      self.constants.insert(symbol, constant);
    }
    let constant = self.constants.get(&symbol)?.as_ref()?;
    (self.ast.span(node).start >= constant.end).then(|| constant.value.clone())
  }

  fn evaluate_constant(&mut self, symbol: SymbolId) -> Option<Constant> {
    let ast = self.ast;
    let semantic = self.semantic;
    if semantic.declarations(symbol).len() != 1 {
      return None;
    }
    let binding = semantic
      .declaration(semantic.symbol(symbol).declaration)
      .node;
    let kinds = &ast.node_kinds().raw;
    let start = binding.index() + 1;
    let declarator = (start..kinds.len().min(start + CONSTANT_SCAN)).find_map(|index| {
      if kinds[index] != NodeKind::VariableDeclarator || !evaluable(kinds[index - 1]) {
        return None;
      }
      let NodeKindData::VariableDeclarator(declarator) =
        ast.kind_data(NodeId::from_raw_unchecked(index as u32))
      else {
        return None;
      };
      (declarator.id(ast).node_id() == binding).then_some(declarator)
    })?;
    let init = declarator.init(ast)?;
    let recording = std::mem::replace(&mut self.recording, true);
    let value = self.evaluate(init);
    self.recording = recording;
    Some(Constant {
      value: value?,
      end: ast.span(declarator.node_id()).end,
    })
  }

  fn terminates(&self, stmt: Stmt) -> bool {
    let ast = self.ast;
    match ast.node_kind(stmt.node_id()) {
      kind if is_terminator(kind) => true,
      NodeKind::BlockStatement | NodeKind::IfStatement | NodeKind::TryStatement => {
        match ast.stmt_data(stmt) {
          StmtData::BlockStatement(block) => self.block_terminates(block),
          StmtData::IfStatement(statement) => self.if_terminates(statement),
          StmtData::TryStatement(statement) => self.try_terminates(statement),
          _ => false,
        }
      }
      _ => false,
    }
  }

  fn block_terminates(&self, block: BlockStatement) -> bool {
    let ast = self.ast;
    ast
      .nodes(block.body(ast))
      .next_back()
      .is_some_and(|stmt| self.terminates(stmt))
  }

  fn if_terminates(&self, statement: IfStatement) -> bool {
    let ast = self.ast;
    let consequent = statement.consequent(ast);
    let alternate = statement.alternate(ast);
    match self.conditions.get(&statement.test(ast).node_id()) {
      Some(value) if value.truthy() => self.terminates(consequent),
      Some(_) => alternate.is_some_and(|alternate| self.terminates(alternate)),
      None => {
        alternate.is_some_and(|alternate| self.terminates(consequent) && self.terminates(alternate))
      }
    }
  }

  fn try_terminates(&self, statement: TryStatement) -> bool {
    let ast = self.ast;
    statement
      .finalizer(ast)
      .is_some_and(|finalizer| self.block_terminates(finalizer))
      || (self.block_terminates(statement.block(ast))
        && statement
          .handler(ast)
          .is_none_or(|handler| self.block_terminates(handler.body(ast))))
  }
}

struct Constant {
  value: DefineLiteral,
  end: u32,
}

impl<'a> Visit<'a> for Analyzer<'_, 'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn visit_stmt(&mut self, node: Stmt) {
    if self.touches(node.node_id()) {
      node.visit_children_with(self);
    }
  }

  fn visit_expr(&mut self, node: Expr) {
    if self.touches(node.node_id()) {
      node.visit_children_with(self);
    }
  }

  fn visit_stmts(&mut self, node: SubRange<Stmt>) {
    let ast = self.ast;
    let mut terminated = false;
    let mut statements = ast.nodes(node).peekable();
    while let Some(stmt) = statements.next() {
      if terminated {
        if matches!(ast.kind_data(stmt.node_id()), NodeKindData::Function(_)) {
          self.visit_stmt(stmt);
        } else {
          self.dead.push(Dead::Stmt(stmt));
        }
        continue;
      }
      self.visit_stmt(stmt);
      terminated = self.function_depth > 0 && statements.peek().is_some() && self.terminates(stmt);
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
    self.dead.push(Dead::Expr(test));
    if let Some(dead) = dead {
      self.dead.push(Dead::Stmt(dead));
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
    self.dead.push(Dead::Expr(test));
    self.dead.push(Dead::Expr(dead));
    self.visit_expr(live);
  }

  fn visit_logical_expression(&mut self, node: LogicalExpression) {
    let ast = self.ast;
    let left = node.left(ast);
    let Some(value) = self.evaluate(left) else {
      node.visit_children_with(self);
      return;
    };
    let operator = node.operator(ast);
    let keep_right = match operator {
      LogicalOperator::And => value.truthy(),
      LogicalOperator::Or => !value.truthy(),
      LogicalOperator::NullishCoalescing => value.nullish(),
    };
    let left_replaced = match operator {
      LogicalOperator::And | LogicalOperator::Or => {
        keep_right || matches!(value, DefineLiteral::Bool(_))
      }
      LogicalOperator::NullishCoalescing => keep_right,
    };
    self.conditions.insert(left.node_id(), value);
    if left_replaced {
      self.dead.push(Dead::Expr(left));
    } else {
      self.visit_expr(left);
    }
    let right = node.right(ast);
    if keep_right {
      self.visit_expr(right);
    } else {
      self.dead.push(Dead::Expr(right));
    }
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

#[derive(Clone, Copy)]
enum Dead {
  Stmt(Stmt),
  Expr(Expr),
}

struct References<'s, 'a> {
  ast: &'s Ast<'a>,
  semantic: &'s Semantic<'a>,
  symbols: Vec<SymbolId>,
}

impl<'a> Visit<'a> for References<'_, 'a> {
  fn ast(&self) -> &Ast<'a> {
    self.ast
  }

  fn enter_node(&mut self, node: NodeKindData) {
    if let Some(reference) = self.semantic.reference_of(node.node_id()) {
      let reference = self.semantic.reference(reference);
      if let Some(symbol) = reference.symbol
        && !reference.flags.is_uncertain()
      {
        self.symbols.push(symbol);
      }
    }
  }
}

struct DeadFunctions<'s, 'a> {
  ast: &'s Ast<'a>,
  semantic: &'s Semantic<'a>,
  defines: &'s [Arc<WalkData>],
  nodes: Vec<Dead>,
  dead: Vec<Span>,
}

impl<'s, 'a> DeadFunctions<'s, 'a> {
  fn new(
    ast: &'s Ast<'a>,
    semantic: &'s Semantic<'a>,
    defines: &'s [Arc<WalkData>],
    nodes: Vec<Dead>,
  ) -> Self {
    let dead = merge_spans(
      nodes
        .iter()
        .map(|node| match node {
          Dead::Stmt(stmt) => stmt.span(ast),
          Dead::Expr(expr) => expr.span(ast),
        })
        .collect(),
    );
    Self {
      ast,
      semantic,
      defines,
      nodes,
      dead,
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
    let mut references = References {
      ast: self.ast,
      semantic: self.semantic,
      symbols: Vec::new(),
    };
    let mut targets = None;
    let dead_size: usize = self
      .dead
      .iter()
      .map(|span| (span.end - span.start) as usize)
      .sum();
    if dead_size * 2 > self.ast.source().len() {
      let collected = self.collect_targets();
      references.symbols = collected
        .keys()
        .copied()
        .filter(|&symbol| self.used_in_dead_code(symbol))
        .collect();
      targets = Some(collected);
    } else {
      for node in &self.nodes {
        match *node {
          Dead::Stmt(stmt) => stmt.visit_with(&mut references),
          Dead::Expr(expr) => expr.visit_with(&mut references),
        }
      }
    }
    if references.symbols.is_empty() || self.has_direct_eval() {
      return FxHashSet::default();
    }
    let targets = targets.get_or_insert_with(|| self.collect_targets());
    let mut seen = FxHashSet::default();
    let mut candidates: Vec<(SymbolId, Target)> = Vec::new();
    while let Some(symbol) = references.symbols.pop() {
      if !seen.insert(symbol) {
        continue;
      }
      let Some(&target) = targets.get(&symbol) else {
        continue;
      };
      if !self.is_removable(symbol) {
        continue;
      }
      candidates.push((symbol, target));
      match self.ast.kind_data(target.node) {
        NodeKindData::Function(function) => function.visit_with(&mut references),
        NodeKindData::ArrowFunctionExpression(arrow) => arrow.visit_with(&mut references),
        _ => {}
      }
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

  fn used_in_dead_code(&self, symbol: SymbolId) -> bool {
    self.semantic.uses(symbol).iter().any(|&reference| {
      let reference = self.semantic.reference(reference);
      !reference.flags.is_uncertain() && covers(&self.dead, self.ast.span(reference.node).start)
    })
  }

  fn has_direct_eval(&self) -> bool {
    let source = self.ast.source().as_bytes();
    (memchr::memmem::find(source, b"eval").is_some()
      || memchr::memmem::find(source, b"\\u").is_some())
      && self.semantic.iter_references().any(|entry| {
        entry.reference.symbol.is_none() && self.ast.get_utf8(entry.reference.name) == "eval"
      })
  }

  fn collect_targets(&self) -> FxHashMap<SymbolId, Target> {
    let ast = self.ast;
    let kinds = &ast.node_kinds().raw;
    let mut targets = FxHashMap::default();
    for index in nodes_matching(kinds, target_bit) {
      let node = NodeId::from_raw_unchecked(index);
      let identifier = if kinds[index as usize] == NodeKind::Function
        && let NodeKindData::Function(function) = ast.kind_data(node)
        && function.function_type(ast) == FunctionType::FunctionDeclaration
      {
        function.id(ast).map(|identifier| identifier.node_id())
      } else if kinds.get(index as usize + 1) == Some(&NodeKind::VariableDeclarator)
        && let NodeKindData::VariableDeclarator(declarator) =
          ast.kind_data(NodeId::from_raw_unchecked(index + 1))
        && declarator
          .init(ast)
          .is_some_and(|init| init.node_id() == node)
        && let BindingPatternData::BindingIdentifier(identifier) =
          ast.binding_pattern_data(declarator.id(ast))
      {
        Some(identifier.node_id())
      } else {
        None
      };
      let Some(identifier) = identifier else {
        continue;
      };
      let span = ast.span(node);
      if covers(&self.dead, span.start) {
        continue;
      }
      if let Some(symbol) = self.semantic.symbol_of(identifier) {
        targets.insert(symbol, Target { node, span });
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

#[derive(Clone, Copy)]
struct Mark {
  index: u32,
  start: u32,
}

fn contains_mark(marks: &[Mark], node: NodeId, start: u32) -> bool {
  let index = node.index() as u32;
  let after = marks.partition_point(|mark| mark.index <= index);
  after > 0 && marks[after - 1].start >= start
}

fn covers(spans: &[Span], position: u32) -> bool {
  let index = spans.partition_point(|span| span.end <= position);
  spans.get(index).is_some_and(|span| span.start <= position)
}
