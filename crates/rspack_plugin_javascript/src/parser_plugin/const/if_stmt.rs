use std::sync::Arc;

use itertools::Itertools;
use rspack_core::ConstDependency;
use rspack_util::{SpanExt, swc::AstSubRangeExt};
use rustc_hash::FxHashSet;
use swc_next_ecma_ast::{
  Ast, BindingPattern, BindingPatternData, GetSpan, NodeKindData, Stmt, VariableKind,
};

use crate::visitors::JavascriptParser;

fn collect_declaration_from_pattern<'a>(
  ast: &'a Ast<'_>,
  pattern: BindingPattern,
  declarations: &mut FxHashSet<&'a str>,
) {
  let mut stack = vec![pattern];
  while let Some(pattern) = stack.pop() {
    match ast.binding_pattern_data(pattern) {
      BindingPatternData::BindingIdentifier(identifier) => {
        declarations.insert(ast.get_utf8(identifier.name(ast)));
      }
      BindingPatternData::AssignmentPattern(assignment) => stack.push(assignment.left(ast)),
      BindingPatternData::BindingRestElement(rest) => stack.push(rest.argument(ast)),
      BindingPatternData::ArrayPattern(array) => {
        stack.extend(ast.optional_nodes(array.elements(ast)).flatten());
        if let Some(rest) = array.rest(ast) {
          stack.push(rest.argument(ast));
        }
      }
      BindingPatternData::ObjectPattern(object) => {
        stack.extend(
          ast
            .nodes(object.properties(ast))
            .map(|property| property.value(ast)),
        );
        if let Some(rest) = object.rest(ast) {
          stack.push(rest.argument(ast));
        }
      }
      BindingPatternData::SimpleAssignmentTarget(_) => {}
    }
  }
}

fn collect_variable_declaration<'a>(
  ast: &'a Ast<'_>,
  declaration: swc_next_ecma_ast::VariableDeclaration,
  declarations: &mut FxHashSet<&'a str>,
) {
  for declarator in ast.nodes(declaration.declarators(ast)) {
    collect_declaration_from_pattern(ast, declarator.id(ast), declarations);
  }
}

/// Collects hoisted `var` and (in non-strict mode) function declaration identifiers.
pub fn get_hoisted_declarations<'a>(
  ast: &'a Ast<'_>,
  stmt: Stmt,
  include_function_declarations: bool,
) -> FxHashSet<&'a str> {
  let mut declarations = FxHashSet::default();
  let mut stmt_stack = vec![stmt];

  while let Some(statement) = stmt_stack.pop() {
    match ast.kind_data(statement.node_id()) {
      NodeKindData::BlockStatement(block) => {
        stmt_stack.extend(ast.nodes(block.body(ast)));
      }
      NodeKindData::IfStatement(statement) => {
        stmt_stack.push(statement.consequent(ast));
        if let Some(alternate) = statement.alternate(ast) {
          stmt_stack.push(alternate);
        }
      }
      NodeKindData::ForStatement(statement) => {
        if let Some(declaration) = statement
          .init(ast)
          .and_then(|init| init.as_variable_declaration(ast))
          && declaration.kind(ast) == VariableKind::Var
        {
          collect_variable_declaration(ast, declaration, &mut declarations);
        }
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::ForInStatement(statement) => {
        if let Some(declaration) = statement.left(ast).as_variable_declaration(ast)
          && declaration.kind(ast) == VariableKind::Var
        {
          collect_variable_declaration(ast, declaration, &mut declarations);
        }
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::ForOfStatement(statement) => {
        if let Some(declaration) = statement.left(ast).as_variable_declaration(ast)
          && declaration.kind(ast) == VariableKind::Var
        {
          collect_variable_declaration(ast, declaration, &mut declarations);
        }
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::DoWhileStatement(statement) => {
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::WhileStatement(statement) => {
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::LabeledStatement(statement) => {
        stmt_stack.push(statement.body(ast));
      }
      NodeKindData::SwitchStatement(statement) => {
        for case in ast.nodes(statement.cases(ast)) {
          stmt_stack.extend(ast.nodes(case.consequent(ast)));
        }
      }
      NodeKindData::TryStatement(statement) => {
        stmt_stack.extend(ast.nodes(statement.block(ast).body(ast)));
        if let Some(handler) = statement.handler(ast) {
          stmt_stack.extend(ast.nodes(handler.body(ast).body(ast)));
        }
        if let Some(finalizer) = statement.finalizer(ast) {
          stmt_stack.extend(ast.nodes(finalizer.body(ast)));
        }
      }
      NodeKindData::Function(function) if include_function_declarations => {
        if let Some(identifier) = function.id(ast) {
          declarations.insert(ast.get_utf8(identifier.name(ast)));
        }
      }
      NodeKindData::VariableDeclaration(declaration)
        if declaration.kind(ast) == VariableKind::Var =>
      {
        for declarator in ast.nodes(declaration.declarators(ast)) {
          collect_declaration_from_pattern(ast, declarator.id(ast), &mut declarations);
        }
      }
      _ => {}
    }
  }

  declarations
}

fn dead_branch_replacement(parser: &JavascriptParser, stmt: Stmt, unreachable: bool) -> String {
  let ast = parser.ast.ast;
  // A jump can bypass an initializer without removing the binding from its
  // enclosing scope. Keep the name in the same lexical environment so that
  // earlier reads and closures still observe the temporal dead zone.
  if unreachable {
    match ast.kind_data(stmt.node_id()) {
      NodeKindData::Class(class) if let Some(id) = class.id(ast) => {
        return format!("let {};", ast.get_utf8(id.name(ast)));
      }
      NodeKindData::VariableDeclaration(decl) if decl.kind(ast) != VariableKind::Var => {
        let mut names = FxHashSet::default();
        collect_variable_declaration(ast, decl, &mut names);
        if !names.is_empty() {
          return format!("let {};", names.iter().sorted_unstable().join(", "));
        }
      }
      _ => {}
    }
  }
  let declarations = get_hoisted_declarations(ast, stmt, !parser.is_strict());
  if declarations.is_empty() {
    "{}".to_string()
  } else {
    format!(
      "{{ var {} }}",
      declarations.iter().sorted_unstable().join(", ")
    )
  }
}

pub(crate) fn replace_dead_branch(scanner: &mut JavascriptParser, stmt: Stmt) {
  replace_statement(scanner, stmt, dead_branch_replacement(scanner, stmt, false));
}

pub(crate) fn replace_unreachable_statement(scanner: &mut JavascriptParser, stmt: Stmt) {
  replace_statement(scanner, stmt, dead_branch_replacement(scanner, stmt, true));
}

fn replace_statement(scanner: &mut JavascriptParser, stmt: Stmt, replacement: String) {
  let ast = scanner.ast.ast;
  let span = stmt.span(ast);
  scanner.add_presentational_dependency(Arc::new(ConstDependency::new(
    (span.real_lo(), span.real_hi()).into(),
    replacement.into_boxed_str(),
  )));
}
