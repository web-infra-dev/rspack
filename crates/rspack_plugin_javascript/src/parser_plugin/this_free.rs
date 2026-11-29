use swc_next_ecma_ast::{ExportDefaultDeclarationKindData, ExprData};

use super::DEFAULT_STAR_JS_WORD;
use crate::{
  Atom,
  visitors::{JavascriptParser, is_this_free_function, is_this_free_function_expression},
};

pub(super) fn local_export_this_free_binding(
  parser: &mut JavascriptParser,
  local_id: &Atom,
  binding: &Atom,
) -> Option<Atom> {
  parser
    .is_this_free_top_level_function(local_id)
    .then(|| binding.clone())
}

pub(super) fn default_export_this_free_binding(
  parser: &mut JavascriptParser,
  expr_data: ExportDefaultDeclarationKindData,
) -> Option<Atom> {
  let ast = parser.ast.ast;
  match expr_data {
    ExportDefaultDeclarationKindData::Function(function) => is_this_free_function(ast, function)
      .then(|| {
        function.id(ast).map_or_else(
          || DEFAULT_STAR_JS_WORD.clone(),
          |identifier| Atom::from(ast.get_utf8(identifier.name(ast))),
        )
      }),
    ExportDefaultDeclarationKindData::Expr(expression) => match ast.expr_data(expression) {
      ExprData::IdentifierReference(identifier) => {
        let name = Atom::from(ast.get_utf8(identifier.name(ast)));
        parser
          .is_this_free_top_level_function(&name)
          .then_some(name)
      }
      _ => is_this_free_function_expression(ast, expression).then(|| DEFAULT_STAR_JS_WORD.clone()),
    },
    _ => None,
  }
}
