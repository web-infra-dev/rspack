use swc_next_ecma_ast::{ExportDefaultDeclarationKindData, ExprData};

use super::{
  DEFAULT_STAR_JS_WORD,
  esm_import_dependency_parser_plugin::{ESM_SPECIFIER_TAG, ESMSpecifierData},
};
use crate::{
  Atom,
  dependency::{ESMExportExpressionDependency, ESMExportSpecifierDependency},
  visitors::{
    BindingState, JavascriptParser, is_this_free_function, is_this_free_function_expression,
  },
};

pub(super) fn declared_this_free(parser: &JavascriptParser) -> Option<bool> {
  parser
    .javascript_options
    .strict_this_context_on_exports
    .map(|strict| !strict)
}

pub(super) fn local_export_this_free(
  parser: &mut JavascriptParser,
  local_id: &Atom,
  binding: &Atom,
) -> bool {
  if let Some(this_free) = declared_this_free(parser) {
    return this_free;
  }
  let this_free = parser.is_this_free_top_level_function(local_id);
  if this_free {
    parser.record_next_this_free_dependency(binding.clone());
  }
  this_free
}

pub(super) fn default_export_this_free(
  parser: &mut JavascriptParser,
  expr_data: ExportDefaultDeclarationKindData,
  identifier_state: Option<BindingState>,
) -> bool {
  if let Some(this_free) = declared_this_free(parser) {
    return this_free
      && identifier_state.is_none_or(|state| {
        parser
          .get_variable_tag_data::<ESMSpecifierData>(state, ESM_SPECIFIER_TAG)
          .is_none()
      });
  }
  let ast = parser.ast.ast;
  let binding = match expr_data {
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
  };
  binding
    .map(|binding| parser.record_next_this_free_dependency(binding))
    .is_some()
}

pub(super) fn finish_this_free_exports(parser: &mut JavascriptParser) {
  for index in parser.take_mutated_this_free_dependencies() {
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
