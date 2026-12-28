use rspack_intern::Atom;
use swc_next_ecma_ast::{
  GetSpan, ImportDeclaration, ImportDeclarationSpecifierData, Stmt, StmtData, SubRange,
};

use crate::{
  JS_DEFAULT_KEYWORD, JavascriptParserPlugin,
  visitors::{
    ExportAllDeclaration, ExportImport, ExportNamedDeclaration, JavascriptParser,
    module_export_name_to_atom,
  },
};

impl JavascriptParser<'_> {
  pub fn module_pre_walk_module_items(&mut self, statements: SubRange<Stmt>) {
    self.for_each_node(statements, |this, statement| {
      this.statement_path.push(this.span(statement).into());
      match this.ast.stmt_data(statement) {
        StmtData::ImportDeclaration(declaration) => {
          this.module_pre_walk_import_declaration(declaration);
        }
        StmtData::ExportAllDeclaration(declaration) => {
          this.module_pre_walk_export_all_declaration(ExportAllDeclaration(declaration));
        }
        StmtData::ExportNamedDeclaration(declaration) => {
          this.module_pre_walk_export_named_declaration(ExportNamedDeclaration(declaration));
        }
        _ => {}
      }
      this.prev_statement = this.statement_path.pop();
    });
  }

  pub fn module_pre_walk_import_declaration(&mut self, declaration: ImportDeclaration) {
    let ast = self.ast();
    let drive = self.plugin_drive();
    let source = ast
      .get_wtf8(declaration.source(ast).value(ast))
      .to_string_lossy();
    let source = Atom::from(source.as_ref());
    let specifiers = declaration.specifiers(ast);
    drive.import(self, declaration, &source);
    self.for_each_node(specifiers, |this, specifier| {
      let ast = this.ast();
      match ast.import_declaration_specifier_data(specifier) {
        ImportDeclarationSpecifierData::ImportSpecifier(named) => {
          let local = named.local(ast);
          let local_name = local.name(ast);
          let identifier_name = Atom::from(ast.get_utf8(local_name));
          let imported = named.imported(ast);
          let export_name = if imported
            .as_identifier_name(ast)
            .is_some_and(|id| id.name(ast) == local_name)
          {
            identifier_name.clone()
          } else {
            module_export_name_to_atom(ast, imported)
          };
          drive.import_specifier(
            this,
            declaration,
            &source,
            Some(&export_name),
            &identifier_name,
            local,
          );
        }
        ImportDeclarationSpecifierData::ImportDefaultSpecifier(default) => {
          let local = default.local(ast);
          let identifier_name = Atom::from(ast.get_utf8(local.name(ast)));
          drive.import_specifier(
            this,
            declaration,
            &source,
            Some(&JS_DEFAULT_KEYWORD),
            &identifier_name,
            local,
          );
        }
        ImportDeclarationSpecifierData::ImportNamespaceSpecifier(namespace) => {
          let local = namespace.local(ast);
          let identifier_name = Atom::from(ast.get_utf8(local.name(ast)));
          drive.import_specifier(this, declaration, &source, None, &identifier_name, local);
        }
      }
    });
  }

  pub fn module_pre_walk_export_all_declaration(&mut self, declaration: ExportAllDeclaration) {
    let ast = self.ast();
    let drive = self.plugin_drive();
    let exported_name = declaration.exported_name(ast);
    let exported_name_span = declaration.exported_name_span(ast);
    let statement = ExportImport::All(declaration);
    let source = statement.source(ast);
    drive.export_import(self, statement, &source);
    drive.export_import_specifier(
      self,
      statement,
      &source,
      None,
      exported_name.as_ref(),
      exported_name_span,
    );
  }

  pub fn module_pre_walk_export_named_declaration(&mut self, export: ExportNamedDeclaration) {
    let ast = self.ast();
    let Some(source) = export.source(ast) else {
      return;
    };
    let specifiers = export.0.specifiers(ast);
    let drive = self.plugin_drive();
    drive.export_import(self, ExportImport::Named(export), &source);
    self.for_each_node(specifiers, |this, specifier| {
      let ast = this.ast();
      let local = module_export_name_to_atom(ast, specifier.local(ast));
      let exported_node = specifier.exported(ast);
      let exported = module_export_name_to_atom(ast, exported_node);
      let span = exported_node.span(ast);
      drive.export_import_specifier(
        this,
        ExportImport::Named(export),
        &source,
        Some(&local),
        Some(&exported),
        Some(span),
      );
    });
  }
}
