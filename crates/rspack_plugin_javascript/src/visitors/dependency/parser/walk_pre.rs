use rspack_util::{
  SpanExt,
  swc::{PropertyKeyValue, classify_property_key},
};
use swc_next_ecma_ast::*;
use swc_next_ecma_semantic::scope::ScopeFlags;

use super::{DestructuringAssignmentProperty, JavascriptParser, PatRef};
use crate::{
  Atom, parser_plugin::JavascriptParserPlugin, utils::eval::BasicEvaluatedExpression,
  visitors::DestructuringAssignmentProperties,
};

fn eval_property_key<'parser>(
  parser: &mut JavascriptParser<'parser>,
  key: PropertyKey,
) -> BasicEvaluatedExpression<'parser> {
  let ast = parser.ast();
  let span = key.span(ast);
  let mut evaluated = BasicEvaluatedExpression::with_range(span.real_lo(), span.real_hi());
  match classify_property_key(ast, key) {
    PropertyKeyValue::StringLiteral(string) => {
      evaluated.set_string(ast.get_wtf8(string.value(ast)).to_string_lossy());
    }
    PropertyKeyValue::NumericLiteral(number) => evaluated.set_number(number.value(ast)),
    PropertyKeyValue::BigIntLiteral(bigint) => {
      if let Some(value) = bigint.value(ast) {
        evaluated.set_bigint(value);
      }
    }
    PropertyKeyValue::IdentifierName(identifier) => {
      evaluated.set_string(ast.get_utf8(identifier.name(ast)));
    }
    PropertyKeyValue::PrivateIdentifier(identifier) => {
      evaluated.set_string(ast.get_utf8(identifier.name(ast)));
    }
    PropertyKeyValue::OtherExpr(expression) => return parser.evaluate_expression(expression),
  }
  evaluated
}

impl JavascriptParser<'_> {
  pub fn pre_walk_module_items(&mut self, statements: SubRange<Stmt>) {
    self.for_each_node(statements, Self::pre_walk_module_item);
  }

  pub fn pre_walk_statements(&mut self, statements: SubRange<Stmt>) {
    self.for_each_node(statements, Self::pre_walk_statement);
  }

  fn pre_walk_module_item(&mut self, statement: Stmt) {
    match self.ast.stmt_data(statement) {
      StmtData::ImportDeclaration(_)
      | StmtData::ExportNamedDeclaration(_)
      | StmtData::ExportDefaultDeclaration(_)
      | StmtData::ExportAllDeclaration(_) => self.is_esm = true,
      _ => self.pre_walk_statement(statement),
    }
  }

  pub fn pre_walk_statement(&mut self, statement: Stmt) {
    let drive = self.plugin_drive();
    self.enter_statement(
      self.span(statement),
      statement,
      |parser, node| {
        // Lexical block functions belong to the block pass. Hoisting hooks
        // would otherwise register them in the enclosing scope.
        if let NodeKindData::Function(function) = parser.ast.kind_data(node.node_id())
          && parser.is_block_scoped_function(function)
        {
          return true;
        }
        drive.pre_statement(parser, node).unwrap_or_default()
      },
      |parser, node| match parser.ast.kind_data(node.node_id()) {
        NodeKindData::BlockStatement(stmt) => parser.pre_walk_block_statement(stmt),
        NodeKindData::DoWhileStatement(stmt) => parser.pre_walk_do_while_statement(stmt),
        NodeKindData::ForInStatement(stmt) => parser.pre_walk_for_in_statement(stmt),
        NodeKindData::ForOfStatement(stmt) => parser.pre_walk_for_of_statement(stmt),
        NodeKindData::ForStatement(stmt) => parser.pre_walk_for_statement(stmt),
        NodeKindData::VariableDeclaration(stmt) => parser.pre_walk_variable_declaration(stmt),
        NodeKindData::IfStatement(stmt) => parser.pre_walk_if_statement(stmt),
        NodeKindData::LabeledStatement(stmt) => parser.pre_walk_labeled_statement(stmt),
        NodeKindData::SwitchStatement(stmt) => parser.pre_walk_switch_statement(stmt),
        NodeKindData::TryStatement(stmt) => parser.pre_walk_try_statement(stmt),
        NodeKindData::WhileStatement(stmt) => parser.pre_walk_while_statement(stmt),
        NodeKindData::WithStatement(stmt) => parser.pre_walk_with_statement(stmt),
        _ => (),
      },
    );
  }

  pub(crate) fn is_block_scoped_function(&self, function: Function) -> bool {
    let ast = self.ast();
    let Some(identifier) = function.id(ast) else {
      return false;
    };
    let Some(semantic) = self.active_semantic() else {
      return false;
    };
    let Some(symbol) = semantic.symbol_of(identifier.node_id()) else {
      return false;
    };
    let scope_id = semantic.scope_of_symbol(symbol);
    let scope = semantic.scope(scope_id);
    let hoist_target = semantic.scope_hoist_target(scope_id);
    if scope_id == hoist_target {
      return false;
    }
    // These functions cannot have an Annex B companion binding.
    if scope.flags.contains(ScopeFlags::STRICT) || function.r#async(ast) || function.generator(ast)
    {
      return true;
    }
    // SWC records an eligible Annex B function's companion var declaration
    // at the same identifier node, separately from its lexical block symbol.
    let name = ast.get_utf8(identifier.name(ast));
    !semantic
      .binding(hoist_target, name.as_bytes())
      .is_some_and(|symbol| {
        semantic.declarations(symbol).any(|declaration| {
          declaration.scope == hoist_target && declaration.node == identifier.node_id()
        })
      })
  }

  fn pre_walk_with_statement(&mut self, stmt: WithStatement) {
    let old_in_with = std::mem::replace(&mut self.in_with, true);
    let body = stmt.body(&self.ast);
    self.pre_walk_statement(body);
    self.in_with = old_in_with;
  }

  fn pre_walk_while_statement(&mut self, stmt: WhileStatement) {
    let body = stmt.body(&self.ast);
    self.pre_walk_statement(body);
  }

  fn pre_walk_catch_clause(&mut self, clause: CatchClause) {
    let body = clause.body(&self.ast);
    self.pre_walk_statement(Stmt::BlockStatement(body));
  }

  fn pre_walk_try_statement(&mut self, stmt: TryStatement) {
    let ast = self.ast();
    let block = stmt.block(ast);
    let handler = stmt.handler(ast);
    let finalizer = stmt.finalizer(ast);
    self.pre_walk_statement(Stmt::BlockStatement(block));
    if let Some(handler) = handler {
      self.pre_walk_catch_clause(handler);
    }
    if let Some(finalizer) = finalizer {
      self.pre_walk_statement(Stmt::BlockStatement(finalizer));
    }
  }

  fn pre_walk_switch_statement(&mut self, stmt: SwitchStatement) {
    let cases = stmt.cases(&self.ast);
    self.for_each_node(cases, |this, case| {
      let consequent = case.consequent(&this.ast);
      this.pre_walk_statements(consequent);
    });
  }

  fn pre_walk_labeled_statement(&mut self, stmt: LabeledStatement) {
    let body = stmt.body(&self.ast);
    self.pre_walk_statement(body);
  }

  fn pre_walk_if_statement(&mut self, stmt: IfStatement) {
    let ast = self.ast();
    let consequent = stmt.consequent(ast);
    let alternate = stmt.alternate(ast);
    self.pre_walk_statement(consequent);
    if let Some(alternate) = alternate {
      self.pre_walk_statement(alternate);
    }
  }

  fn pre_walk_for_statement(&mut self, stmt: ForStatement) {
    let ast = self.ast();
    let init_decl = stmt
      .init(ast)
      .and_then(|init| match ast.for_statement_init_data(init) {
        ForStatementInitData::VariableDeclaration(declaration) => Some(declaration),
        _ => None,
      });
    let body = stmt.body(ast);
    if let Some(declaration) = init_decl {
      self.pre_walk_statement(Stmt::Declaration(Decl::VariableDeclaration(declaration)));
    }
    self.pre_walk_statement(body);
  }

  fn pre_walk_for_head(&mut self, head: ForStatementLeft) {
    if let ForStatementLeftData::VariableDeclaration(declaration) =
      self.ast.for_statement_left_data(head)
    {
      self.pre_walk_variable_declaration(declaration);
    }
  }

  fn pre_walk_for_of_statement(&mut self, stmt: ForOfStatement) {
    let ast = self.ast();
    let is_await = stmt.r#await(ast);
    let left = stmt.left(ast);
    let body = stmt.body(ast);
    if is_await && self.is_top_level_scope() {
      self.plugin_drive().top_level_for_of_await_stmt(self, stmt);
    }
    self.pre_walk_for_head(left);
    self.pre_walk_statement(body);
  }

  pub(super) fn pre_walk_block_statement(&mut self, stmt: BlockStatement) {
    let body = stmt.body(&self.ast);
    self.pre_walk_statements(body);
  }

  fn pre_walk_do_while_statement(&mut self, stmt: DoWhileStatement) {
    let body = stmt.body(&self.ast);
    self.pre_walk_statement(body);
  }

  fn pre_walk_for_in_statement(&mut self, stmt: ForInStatement) {
    let ast = self.ast();
    let left = stmt.left(ast);
    let body = stmt.body(ast);
    self.pre_walk_for_head(left);
    self.pre_walk_statement(body);
  }

  fn pre_walk_variable_declaration(&mut self, decl: VariableDeclaration) {
    if decl.kind(&self.ast) == VariableKind::Var {
      self._pre_walk_variable_declaration(decl);
    }
  }

  pub(super) fn _pre_walk_variable_declaration(&mut self, decl: VariableDeclaration) {
    let drive = self.plugin_drive();
    let declarators = decl.declarators(&self.ast);
    self.for_each_node(declarators, |this, declarator| {
      this.pre_walk_variable_declarator(declarator);
      if !drive
        .pre_declarator(this, declarator, decl)
        .unwrap_or_default()
      {
        let id = declarator.id(&this.ast);
        this.enter_pattern(PatRef::Borrowed(id), |_, _, _| {});
      }
    });
  }

  pub(crate) fn collect_destructuring_assignment_properties(
    &mut self,
    pattern: BindingPattern,
  ) -> Option<DestructuringAssignmentProperties> {
    let ast = self.ast();
    if let Some(object) = pattern.as_object_pattern(ast) {
      return self.collect_destructuring_assignment_properties_from_object_pattern(object);
    }
    if let Some(array) = pattern.as_array_pattern(ast) {
      return self.collect_destructuring_assignment_properties_from_array_pattern(array);
    }
    None
  }

  pub(crate) fn collect_destructuring_assignment_properties_from_object_pattern(
    &mut self,
    object: ObjectPattern,
  ) -> Option<DestructuringAssignmentProperties> {
    let ast = self.ast();
    if object.rest(ast).is_some() {
      return None;
    }
    let properties = object.properties(ast);
    let mut keys = DestructuringAssignmentProperties::default();
    for id in properties.iter() {
      let ast = self.ast();
      let property = ast.get_node_in_sub_range(id);
      let key = property.key(ast);
      let value = property.value(ast);
      let range = key.span(ast).into();
      let shorthand = property.shorthand(ast);
      let id = Atom::from(eval_property_key(self, key).as_string()?);

      keys.insert(DestructuringAssignmentProperty {
        id,
        range,
        pattern: self.collect_destructuring_assignment_properties(value),
        shorthand,
      });
    }
    Some(keys)
  }

  pub(crate) fn collect_destructuring_assignment_properties_from_array_pattern(
    &mut self,
    array: ArrayPattern,
  ) -> Option<DestructuringAssignmentProperties> {
    let ast = self.ast();
    if array.rest(ast).is_some() {
      return None;
    }
    let elements = array.elements(ast);
    let mut keys = DestructuringAssignmentProperties::default();
    let mut buffer = rspack_util::itoa::Buffer::new();
    for (index, id) in elements.iter().enumerate() {
      let ast = self.ast();
      let Some(element) = ast.get_node_in_sub_range(id) else {
        continue;
      };
      let range = element.span(ast).into();
      keys.insert(DestructuringAssignmentProperty {
        id: buffer.format(index).into(),
        range,
        pattern: self.collect_destructuring_assignment_properties(element),
        shorthand: false,
      });
    }
    Some(keys)
  }

  fn pre_walk_variable_declarator(&mut self, declarator: VariableDeclarator) {
    let ast = self.ast();
    let Some(init) = declarator.init(ast) else {
      return;
    };
    let Some(object) = declarator.id(ast).as_object_pattern(ast) else {
      return;
    };
    self.enter_destructuring_assignment(object, init);
  }

  pub(crate) fn pre_walk_assignment_expression(&mut self, assign: AssignmentExpression) {
    let ast = self.ast();
    if let Some(object) = assign.left(ast).as_object_assignment_target(ast) {
      let right = assign.right(ast);
      self.enter_destructuring_assignment(object, right);
    }
  }
}
