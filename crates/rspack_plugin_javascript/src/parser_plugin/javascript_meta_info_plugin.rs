use rspack_core::ModuleConcatenationBailout;
use rspack_util::swc::AstSubRangeExt;
use swc_next_ecma_ast::{Ast, CallExpression, DeclData, Program, StmtData, VariableKind};

use super::{
  JavascriptParserPlugin,
  inner_graph::state::{InnerGraphMapUsage, TopLevelSymbol},
};
use crate::visitors::JavascriptParser;

pub(crate) fn has_top_level_using_declaration(ast: &Ast<'_>, program: Program) -> bool {
  ast.nodes(program.body(ast)).any(|statement| {
    let StmtData::Declaration(declaration) = ast.stmt_data(statement) else {
      return false;
    };
    matches!(
      ast.decl_data(declaration),
      DeclData::VariableDeclaration(variable)
        if matches!(variable.kind(ast), VariableKind::Using | VariableKind::AwaitUsing)
    )
  })
}

pub struct JavascriptMetaInfoPlugin;

#[rspack_macros::implemented_javascript_parser_hooks(builtin)]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for JavascriptMetaInfoPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    if has_top_level_using_declaration(parser.ast.ast, program) {
      // Concatenation would defer disposal to the end of the enclosing scope.
      parser
        .build_info
        .js_mut()
        .extras_mut()
        .module_concatenation_bailout = Some(ModuleConcatenationBailout::TopLevelUsing);
    }
    None
  }

  fn call(
    &self,
    parser: &mut JavascriptParser<'p>,
    _expr: CallExpression,
    for_name: &str,
  ) -> Option<bool> {
    if for_name == "eval" {
      let js = parser.build_info.js_mut();
      js.has_direct_eval = true;
      js.extras_mut().module_concatenation_bailout = Some(ModuleConcatenationBailout::Eval);
      if let Some(top_level_symbol) = parser.inner_graph.get_top_level_symbol() {
        parser.inner_graph.add_usage(
          TopLevelSymbol::global(),
          InnerGraphMapUsage::TopLevel(top_level_symbol),
        );
      } else {
        parser.inner_graph.bailout();
      }
    }

    None
  }

  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    let js = parser.build_info.js_mut();
    let declarations = js.top_level_declarations.get_or_insert_default();
    let has_direct_eval = js.has_direct_eval;
    let mut mutated = Vec::new();
    let definitions = &parser.definitions_db;
    definitions.for_each_current_variable(|name, info| {
      if !definitions.expect_get_variable(info).is_free() {
        // Direct eval can reach any top-level binding through a FREE alias.
        if has_direct_eval {
          mutated.push(name.clone());
        }
        declarations.insert(name);
      }
    });
    for name in mutated {
      parser.mark_mutated_binding(name);
    }
    None
  }
}
