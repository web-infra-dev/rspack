use swc_next_ecma_ast::{ExportDefaultDeclarationKindData, ExprData};

use crate::{
  Atom,
  dependency::{
    CommonJsExportRequireDependency, CommonJsExportsDependency, ESMExportExpressionDependency,
    ESMExportSpecifierDependency,
  },
  visitors::{JavascriptParser, is_this_free_function, is_this_free_function_expression},
};

pub(super) fn local_export_this_free(parser: &mut JavascriptParser, local_id: &Atom) -> bool {
  let this_free = parser.is_this_free_top_level_function(local_id);
  if this_free {
    parser.record_next_this_free_dependency();
  }
  this_free
}

pub(super) fn default_export_this_free(
  parser: &mut JavascriptParser,
  expr_data: ExportDefaultDeclarationKindData,
) -> bool {
  let ast = parser.ast.ast;
  let this_free = match expr_data {
    ExportDefaultDeclarationKindData::Function(function) => is_this_free_function(ast, function),
    ExportDefaultDeclarationKindData::Expr(expression) => match ast.expr_data(expression) {
      ExprData::IdentifierReference(identifier) => {
        parser.is_this_free_top_level_function(&Atom::from(ast.get_utf8(identifier.name(ast))))
      }
      _ => is_this_free_function_expression(ast, expression),
    },
    _ => false,
  };
  if this_free {
    parser.record_next_this_free_dependency();
  }
  this_free
}

pub(super) fn finish_this_free_exports(parser: &mut JavascriptParser) {
  for index in parser.take_this_free_dependencies_under_direct_eval() {
    let Some(dependency) = parser.get_dependency_mut(index) else {
      continue;
    };
    if let Some(dependency) = dependency.downcast_mut::<ESMExportSpecifierDependency>() {
      dependency.clear_this_free();
    } else if let Some(dependency) = dependency.downcast_mut::<ESMExportExpressionDependency>() {
      dependency.clear_this_free();
    }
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
