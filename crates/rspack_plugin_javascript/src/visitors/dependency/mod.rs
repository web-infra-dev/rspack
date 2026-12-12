mod context_dependency_helper;
mod parser;
mod util;

use std::sync::Arc;

use rspack_core::{
  AsyncDependenciesBlock, BoxDependency, BuildInfo, BuildMeta, CompilerOptions,
  DependencyCodeGenerationRef, FactoryMeta, JavascriptParserOptions, ModuleIdentifier, ModuleLayer,
  ModuleType, ParseMeta, ResourceData, RuntimeGlobals, SideEffectsBailoutItemWithSpan,
  ValueCacheVersions,
  rspack_sources::{BoxSource, ReplaceSource, SourceExt},
};
use rspack_error::Diagnostic;
use rspack_util::swc::RspackComments;
use rustc_hash::FxHashSet;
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
    OptionalMembers, PatRef, RootName, ScopeTerminated, TagInfoData, TopLevelScope, estree::*,
  },
  util::*,
};
use crate::{
  BoxJavascriptParserPlugin, InitializeEvaluating, JavaScriptParserPluginDrive,
  define_plugin::DefineParserPlugin,
  parser_and_generator::{ParserRuntimeRequirementsData, RegisteredParserPlugin},
};

pub(crate) struct DefineEdits {
  pub source: ReplaceSource,
  pub has_complex_edit: bool,
  pub runtime_requirements: RuntimeGlobals,
}

pub(crate) enum WalkMode<'a> {
  Defines(&'a mut DefineEdits),
  LocalDce,
  Dependencies,
}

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

pub(crate) struct ScanContext<'a> {
  pub source: &'a str,
  pub ast: &'a ParsedJavaScriptAst<'a>,
  pub resource_data: &'a ResourceData,
  pub compiler_options: &'a CompilerOptions,
  pub value_cache_versions: &'a ValueCacheVersions,
  pub module_type: &'a ModuleType,
  pub module_layer: Option<&'a ModuleLayer>,
  pub factory_meta: Option<&'a FactoryMeta>,
  pub module_identifier: ModuleIdentifier,
  pub javascript_options: &'a JavascriptParserOptions,
  pub parser_runtime_requirements: &'a ParserRuntimeRequirementsData,
}

impl ScanContext<'_> {
  #[allow(clippy::too_many_arguments)]
  fn walk(
    &self,
    drive: &JavaScriptParserPluginDrive,
    mode: WalkMode<'_>,
    build_meta: &mut BuildMeta,
    build_info: &mut BuildInfo,
    semicolons: &mut FxHashSet<u32>,
    parse_meta: ParseMeta,
  ) -> Result<ScanDependenciesResult, Vec<Diagnostic>> {
    let mut parser = JavascriptParser::new(
      self.source,
      self.ast,
      self.compiler_options,
      self.value_cache_versions,
      self.javascript_options,
      drive,
      &self.module_identifier,
      self.module_type,
      self.module_layer,
      self.resource_data,
      self.factory_meta,
      build_meta,
      build_info,
      semicolons,
      parse_meta,
      self.parser_runtime_requirements,
    );
    parser.walk_mode = mode;
    parser.walk_program(self.ast.program);
    parser.into_results()
  }

  // Only Define edits escape this walk. Import and evaluation hooks supply the
  // same binding information used by the ordinary parser.
  #[allow(clippy::too_many_arguments)]
  pub fn apply_defines(
    &self,
    source: &BoxSource,
    plugins: &[RegisteredParserPlugin],
    build_info: &mut BuildInfo,
    semicolons: &FxHashSet<u32>,
    diagnostics: &mut Vec<Diagnostic>,
    runtime_requirements: &mut RuntimeGlobals,
  ) -> Result<Option<BoxSource>, Vec<Diagnostic>> {
    if self.ast.ast.source_type() != swc_next_ecma_ast::SourceType::Module {
      return Ok(None);
    }
    let definitions = plugins.iter().filter_map(|plugin| match plugin {
      RegisteredParserPlugin::Define(data) => Some(data),
      RegisteredParserPlugin::Other(_) => None,
    });
    // this and meta properties don't necessarily have an IdentifierReference.
    let may_match = definitions.clone().any(|d| {
      ["this", "import", "new"]
        .iter()
        .any(|root| d.complex_roots.contains(*root))
    }) || self.ast.semantic.iter_references().any(|r| {
      let name = self.ast.ast.get_utf8(r.reference.name);
      definitions.clone().any(|d| d.complex_roots.contains(name))
    });
    if !may_match {
      return Ok(None);
    }
    let mut define_hooks: Vec<BoxJavascriptParserPlugin> = Vec::with_capacity(plugins.len() + 2);
    for data in definitions {
      define_hooks.push(Box::new(DefineParserPlugin::new(Arc::clone(data))));
    }
    define_hooks.push(Box::new(InitializeEvaluating));
    define_hooks.push(Box::new(crate::ESMImportDependencyParserPlugin));
    let drive = JavaScriptParserPluginDrive::new(define_hooks);
    let mut info = BuildInfo::default();
    let mut edits = DefineEdits {
      source: ReplaceSource::new(Arc::clone(source)),
      has_complex_edit: false,
      runtime_requirements: RuntimeGlobals::empty(),
    };
    let result = self.walk(
      &drive,
      WalkMode::Defines(&mut edits),
      &mut BuildMeta::default(),
      &mut info,
      &mut semicolons.clone(),
      ParseMeta::default(),
    )?;
    // Even an identity replacement can become a real edit after a config change.
    build_info
      .value_dependencies
      .extend(info.value_dependencies);
    if !edits.has_complex_edit {
      return Ok(None);
    }
    diagnostics.extend(result.warning_diagnostics);
    *runtime_requirements = edits.runtime_requirements;
    Ok(Some(edits.source.boxed()))
  }

  pub fn scan_dependencies(
    &self,
    plugins: impl Iterator<Item = BoxJavascriptParserPlugin>,
    local_dce: bool,
    build_meta: &mut BuildMeta,
    build_info: &mut BuildInfo,
    semicolons: &mut FxHashSet<u32>,
    parse_meta: ParseMeta,
  ) -> Result<ScanDependenciesResult, Vec<Diagnostic>> {
    let drive = JavascriptParser::build_plugin_drive(
      self.compiler_options,
      self.javascript_options,
      self.module_type,
      build_info,
      plugins,
    );
    self.walk(
      &drive,
      if local_dce && self.ast.ast.source_type() == swc_next_ecma_ast::SourceType::Module {
        WalkMode::LocalDce
      } else {
        WalkMode::Dependencies
      },
      build_meta,
      build_info,
      semicolons,
      parse_meta,
    )
  }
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
  module_parser_options: Option<&rspack_core::ParserOptions>,
  semicolons: &mut FxHashSet<u32>,
  parser_plugins: &mut Vec<BoxJavascriptParserPlugin>,
  parse_meta: ParseMeta,
  parser_runtime_requirements: &ParserRuntimeRequirementsData,
) -> Result<ScanDependenciesResult, Vec<Diagnostic>> {
  let javascript_options = module_parser_options
    .and_then(|p| p.get_javascript())
    .expect("should at least have a global javascript parser options");
  let local_dce = (module_type.is_js_auto() || module_type.is_js_esm())
    && !parser_plugins
      .iter()
      .any(|plugin| plugin.local_dce_bailout());
  ScanContext {
    source,
    ast,
    resource_data,
    compiler_options,
    value_cache_versions,
    module_type,
    module_layer,
    factory_meta,
    module_identifier,
    javascript_options,
    parser_runtime_requirements,
  }
  .scan_dependencies(
    parser_plugins.drain(..),
    local_dce,
    build_meta,
    build_info,
    semicolons,
    parse_meta,
  )
}
