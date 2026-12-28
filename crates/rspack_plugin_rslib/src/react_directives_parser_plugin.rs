use std::sync::Arc;

use rspack_core::ConstDependency;
use rspack_plugin_javascript::{JavascriptParserPlugin, visitors::JavascriptParser};
use rspack_util::swc::AstSubRangeExt;
use swc_next_ecma_ast::{GetSpan, Program};

pub struct ReactDirectivesParserPlugin;

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for ReactDirectivesParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    let ast = parser.ast();
    let directives = program.directives(ast);
    let (values, spans): (Vec<String>, Vec<_>) = ast
      .nodes(directives)
      .take_while(|directive| ast.get_utf8(directive.value(ast)).starts_with("use "))
      .map(|directive| {
        (
          format!("\"{}\"", ast.get_utf8(directive.value(ast))),
          directive.span(ast),
        )
      })
      .unzip();

    if values.is_empty() {
      return None;
    }

    parser
      .build_info
      .extras
      .insert_serialize("react_directives", &values)
      .expect("react directives should serialize to JSON");

    for span in spans {
      parser.add_presentational_dependency(Arc::new(ConstDependency::new(span.into(), "".into())));
    }

    None
  }
}
