use swc_next_ecma_ast::{
  Decl, ExportDefaultDeclarationKindData, ExprData, GetSpan, NodeKindData, Stmt, StmtData,
  SubRange, VariableDeclaration, VariableKind,
};

use super::{
  JavascriptParser,
  estree::{ExportDefaultDeclaration, ExportLocal, ExportNamedDeclaration},
};
use crate::{
  Atom, JS_DEFAULT_KEYWORD, parser_plugin::JavascriptParserPlugin,
  visitors::module_export_name_to_atom,
};

impl JavascriptParser<'_> {
  pub fn block_pre_walk_module_items(&mut self, statements: SubRange<Stmt>) {
    self.for_each_node(statements, Self::block_pre_walk_module_item);
  }

  pub fn block_pre_walk_statements(&mut self, statements: SubRange<Stmt>) {
    self.for_each_node(statements, Self::block_pre_walk_statement);
  }

  pub fn block_pre_walk_module_item(&mut self, statement: Stmt) {
    let ast = self.ast();
    match ast.stmt_data(statement) {
      StmtData::ImportDeclaration(_)
      | StmtData::ExportAllDeclaration(_)
      | StmtData::ExportNamedDeclaration(_)
      | StmtData::ExportDefaultDeclaration(_) => {
        let span = statement.span(ast);
        let drive = self.plugin_drive();
        self.enter_statement(
          span,
          statement,
          |parser, node| {
            drive
              .block_pre_module_declaration(parser, node)
              .unwrap_or_default()
          },
          |parser, node| match parser.ast.stmt_data(node) {
            StmtData::ExportNamedDeclaration(declaration) => {
              parser.block_pre_walk_export_named_declaration(ExportNamedDeclaration(declaration))
            }
            StmtData::ExportDefaultDeclaration(declaration) => parser
              .block_pre_walk_export_default_declaration(ExportDefaultDeclaration(declaration)),
            _ => (),
          },
        );
      }
      _ => self.block_pre_walk_statement(statement),
    }
  }

  pub fn block_pre_walk_statement(&mut self, statement: Stmt) {
    let drive = self.plugin_drive();
    self.enter_statement(
      self.span(statement),
      statement,
      |parser, node| drive.block_pre_statement(parser, node).unwrap_or_default(),
      |parser, node| match parser.ast.kind_data(node.node_id()) {
        NodeKindData::VariableDeclaration(declaration) => {
          parser.block_pre_walk_variable_declaration(declaration)
        }
        NodeKindData::Function(function) => {
          if parser.is_block_scoped_function(function)
            && let Some(identifier) = function.id(&parser.ast)
          {
            // Semantic bindings are already active; run declaration hooks in
            // the block so runtime-name collisions are handled in that scope.
            parser.enter_ident(identifier, |_, _, _| {});
          }
        }
        NodeKindData::ExpressionStatement(expression) => {
          parser.block_pre_walk_expression_statement(expression)
        }
        _ => (),
      },
    );
  }

  fn block_pre_walk_expression_statement(
    &mut self,
    statement: swc_next_ecma_ast::ExpressionStatement,
  ) {
    let expression = statement.expression(&self.ast);
    if let ExprData::AssignmentExpression(assignment) = self.ast.expr_data(expression) {
      self.pre_walk_assignment_expression(assignment);
    }
  }

  pub(super) fn block_pre_walk_variable_declaration(&mut self, declaration: VariableDeclaration) {
    let kind = declaration.kind(&self.ast);
    if kind == VariableKind::Var {
      return;
    }
    if kind == VariableKind::AwaitUsing && self.is_top_level_scope() {
      self
        .plugin_drive()
        .top_level_await_using_declaration(self, declaration);
    }
    self._pre_walk_variable_declaration(declaration);
  }

  fn block_pre_walk_export_named_declaration(&mut self, export: ExportNamedDeclaration) {
    let ast = self.ast();
    if export.0.source(ast).is_some() {
      return;
    }
    let declaration = export.0.declaration(ast);
    let specifiers = export.0.specifiers(ast);
    let drive = self.plugin_drive();
    drive.export(self, ExportLocal::Named(export));
    if let Some(declaration) = declaration {
      let statement = Stmt::Declaration(declaration);
      let prev = self.prev_statement;
      self.pre_walk_statement(statement);
      self.prev_statement = prev;
      self.block_pre_walk_statement(statement);
      self.enter_declaration(declaration, |parser, identifier, name| {
        let span = parser.span(identifier);
        let name = Atom::from(name);
        drive.export_specifier(parser, ExportLocal::Named(export), &name, &name, span);
      });
    } else {
      self.for_each_node(specifiers, |this, specifier| {
        let ast = this.ast();
        let local = module_export_name_to_atom(ast, specifier.local(ast));
        let exported_node = specifier.exported(ast);
        let exported = module_export_name_to_atom(ast, exported_node);
        let span = exported_node.span(ast);
        drive.export_specifier(this, ExportLocal::Named(export), &local, &exported, span);
      });
    }
  }

  fn block_pre_walk_export_default_declaration(&mut self, export: ExportDefaultDeclaration) {
    let ast = self.ast();
    let drive = self.plugin_drive();
    let declaration = export.declaration(ast);
    let declaration_kind = ast.export_default_declaration_kind_data(declaration);
    drive.export(self, ExportLocal::Default(export));
    match declaration_kind {
      ExportDefaultDeclarationKindData::Class(class) => {
        let statement = Stmt::Declaration(Decl::Class(class));
        let prev = self.prev_statement;
        self.pre_walk_statement(statement);
        self.prev_statement = prev;
        self.block_pre_walk_statement(statement);
        let ast = self.ast();
        if let Some(identifier) = class.id(ast) {
          let name = Atom::from(ast.get_utf8(identifier.name(ast)));
          let span = identifier.span(ast);
          drive.export_specifier(
            self,
            ExportLocal::Default(export),
            &name,
            &JS_DEFAULT_KEYWORD,
            span,
          );
        } else {
          drive.export_expression(self, export, declaration);
        }
      }
      ExportDefaultDeclarationKindData::Function(function) => {
        let statement = Stmt::Declaration(Decl::Function(function));
        let prev = self.prev_statement;
        self.pre_walk_statement(statement);
        self.prev_statement = prev;
        self.block_pre_walk_statement(statement);
        let ast = self.ast();
        if let Some(identifier) = function.id(ast) {
          let name = Atom::from(ast.get_utf8(identifier.name(ast)));
          let span = identifier.span(ast);
          drive.export_specifier(
            self,
            ExportLocal::Default(export),
            &name,
            &JS_DEFAULT_KEYWORD,
            span,
          );
        } else {
          drive.export_expression(self, export, declaration);
        }
      }
      _ => {
        drive.export_expression(self, export, declaration);
      }
    }
  }
}
