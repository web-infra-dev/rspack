use std::sync::Arc;

use rspack_core::ConstDependency;
use rspack_plugin_javascript::{JavascriptParserPlugin, visitors::JavascriptParser};
use swc_next_ecma_ast::{GetSpan, Program};

pub struct HashbangParserPlugin;

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for HashbangParserPlugin {
  fn program(&self, parser: &mut JavascriptParser<'p>, program: Program) -> Option<bool> {
    let ast = parser.ast();
    let hashbang = program.hashbang(ast)?;
    let hashbang_span = hashbang.span(ast);
    let hashbang_value = ast.get_utf8(hashbang.value(ast));

    // SWC Next stores the hashbang value without the leading "#!".
    let normalized_hashbang = format!("#!{hashbang_value}");

    // Store hashbang in build_info for later use during rendering
    parser
      .build_info
      .extras
      .insert_serialize("hashbang", &normalized_hashbang)
      .expect("hashbang string should serialize to JSON");

    parser.add_presentational_dependency(Arc::new(ConstDependency::new(
      hashbang_span.into(),
      "".into(),
    )));

    None
  }
}
