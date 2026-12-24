mod context_dependency_helper;
mod parser;
mod util;

use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BuildInfo, BuildMeta, CompilerOptions,
  DependencyCodeGenerationRef, FactoryMeta, ModuleIdentifier, ModuleLayer, ModuleType, ParseMeta,
  ParserOptions, ResourceData, SideEffectsBailoutItemWithSpan, TSEnumValue, ValueCacheVersions,
};
use rspack_error::Diagnostic;
use rspack_intern::Atom;
use rspack_util::swc::RspackComments;
use rustc_hash::{FxHashMap, FxHashSet};
use swc_next_ecma_ast::{Ast, Program};
use swc_next_ecma_semantic::Semantic;

pub(crate) use self::parser::{
  StatementPath, is_this_free_function, is_this_free_function_expression,
  member_property_key_to_atom,
};
pub use self::{
  context_dependency_helper::{ContextModuleScanResult, create_context_dependency},
  parser::{
    AllowedMemberTypes, AtomMembers, CallExpressionInfo, CallHooksName,
    DestructuringAssignmentProperties, DestructuringAssignmentProperty, ExportedVariableInfo,
    ExpressionExpressionInfo, JavascriptParser, MemberExpressionInfo, MemberRanges,
    OptionalMembers, PatRef, RootName, TagInfoData, TopLevelScope, estree::*,
  },
  util::*,
};
use crate::{BoxJavascriptParserPlugin, parser_and_generator::ParserRuntimeRequirementsData};

pub struct ScanDependenciesResult {
  pub dependencies: Vec<BoxDependency>,
  pub blocks: Vec<Box<AsyncDependenciesBlock>>,
  pub presentational_dependencies: Vec<DependencyCodeGenerationRef>,
  pub warning_diagnostics: Vec<Diagnostic>,
  pub side_effects_item: Option<SideEffectsBailoutItemWithSpan>,
}

pub struct ParsedJavaScriptAst<'ast> {
  pub ast: &'ast Ast<'ast>,
  pub comments: &'ast RspackComments<'ast>,
  pub semantic: &'ast Semantic<'ast>,
  pub program: Program,
}

#[allow(clippy::too_many_arguments)]
pub fn scan_dependencies(
  source: &str,
  ast: &ParsedJavaScriptAst<'_>,
  resource_data: &ResourceData,
  compiler_options: &CompilerOptions,
  value_cache_versions: &ValueCacheVersions,
  module_type: &ModuleType,
  module_layer: Option<&ModuleLayer>,
  factory_meta: Option<&FactoryMeta>,
  build_meta: &mut BuildMeta,
  build_info: &mut BuildInfo,
  module_identifier: ModuleIdentifier,
  module_parser_options: Option<&ParserOptions>,
  semicolons: &mut FxHashSet<u32>,
  parser_plugins: &mut Vec<BoxJavascriptParserPlugin>,
  parse_meta: ParseMeta,
  exported_ts_enums: Option<FxHashMap<Atom, TSEnumValue>>,
  parser_runtime_requirements: &ParserRuntimeRequirementsData,
) -> Result<ScanDependenciesResult, Vec<Diagnostic>> {
  let javascript_options = module_parser_options
    .and_then(|p| p.get_javascript())
    .expect("should at least have a global javascript parser options");
  // The drive is owned here and borrowed by the parser: hooks receive
  // `&mut parser`, so a parser that owned its drive could not lend it out
  // without cloning the handle on every hook call.
  let plugin_drive = JavascriptParser::build_plugin_drive(
    compiler_options,
    javascript_options,
    module_type,
    build_info,
    parser_plugins,
  );
  let mut parser = JavascriptParser::new(
    source,
    ast,
    compiler_options,
    value_cache_versions,
    javascript_options,
    &plugin_drive,
    &module_identifier,
    module_type,
    module_layer,
    resource_data,
    factory_meta,
    build_meta,
    build_info,
    semicolons,
    parse_meta,
    exported_ts_enums,
    parser_runtime_requirements,
  );

  parser.walk_program(ast.program);
  parser.into_results()
}
