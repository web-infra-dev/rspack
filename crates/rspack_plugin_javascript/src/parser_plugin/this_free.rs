use swc_next_ecma_ast::{ExportDefaultDeclarationKindData, ExprData};

use crate::{
  Atom,
  dependency::{CommonJsExportRequireDependency, CommonJsExportsDependency},
  visitors::{JavascriptParser, is_this_free_function, is_this_free_function_expression},
};

pub(super) fn default_export_this_free(
  parser: &mut JavascriptParser,
  expr_data: ExportDefaultDeclarationKindData,
) -> bool {
  let ast = parser.ast.ast;
  match expr_data {
    ExportDefaultDeclarationKindData::Function(function) => is_this_free_function(ast, function),
    ExportDefaultDeclarationKindData::Expr(expression) => match ast.expr_data(expression) {
      ExprData::IdentifierReference(identifier) => {
        parser.is_this_free_top_level_function(&Atom::from(ast.get_utf8(identifier.name(ast))))
      }
      _ => is_this_free_function_expression(ast, expression),
    },
    _ => false,
  }
}

pub(super) fn finish_this_free_common_js_exports(parser: &mut JavascriptParser) {
  for index in parser.take_this_free_common_js_dependencies() {
    let Some(dependency) = parser.get_dependency_mut(index) else {
      continue;
    };
    if let Some(dependency) = dependency.downcast_mut::<CommonJsExportsDependency>() {
      dependency.set_this_free();
    } else if let Some(dependency) = dependency.downcast_mut::<CommonJsExportRequireDependency>() {
      dependency.set_this_free();
    }
  }
}
