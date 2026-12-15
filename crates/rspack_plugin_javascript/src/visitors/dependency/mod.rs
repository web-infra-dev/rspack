mod context_dependency_helper;
mod dce;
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
    OptionalMembers, PatRef, RootName, TagInfoData, TopLevelScope, estree::*,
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
  pub runtime_requirements: RuntimeGlobals,
}

pub(crate) struct DefineRewrite {
  pub source: BoxSource,
  pub warnings: Vec<Diagnostic>,
  pub runtime_requirements: RuntimeGlobals,
}

pub(crate) enum WalkMode<'a> {
  CollectDependencies(dce::Plan),
  PrepareDce(Option<&'a crate::provide_plugin::ProvideHooks>),
  Dce(dce::Plan),
  RewriteDefines(&'a mut DefineEdits),
}

pub struct ScanDependenciesResult {
  pub dependencies: Vec<BoxDependency>,
  pub blocks: Vec<Box<AsyncDependenciesBlock>>,
  pub presentational_dependencies: Vec<DependencyCodeGenerationRef>,
  pub warning_diagnostics: Vec<Diagnostic>,
  pub side_effects_item: Option<SideEffectsBailoutItemWithSpan>,
}

pub struct ParsedJavaScriptAst<'ast> {
  pub(crate) literals: Option<
    &'ast rustc_hash::FxHashMap<
      swc_next_ecma_ast::NodeId,
      Arc<crate::define_plugin::DefineLiteral>,
    >,
  >,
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
  pub fn rewrite_defines(
    &self,
    source: &BoxSource,
    plugins: &[RegisteredParserPlugin],
    provide: &mut crate::provide_plugin::ProvideHooks,
    build_info: &mut BuildInfo,
    semicolons: &FxHashSet<u32>,
  ) -> Result<Option<DefineRewrite>, Vec<Diagnostic>> {
    if !plugins
      .iter()
      .any(|p| matches!(p, RegisteredParserPlugin::Define(_)))
    {
      return Ok(None);
    }
    let mut define_hooks: Vec<BoxJavascriptParserPlugin> = Vec::new();
    for plugin in plugins {
      match plugin {
        RegisteredParserPlugin::Define(table) => {
          define_hooks.push(Box::new(DefineParserPlugin::new(Arc::clone(table))))
        }
        RegisteredParserPlugin::Provide(plugin) => define_hooks.push(Box::new(plugin.clone())),
        RegisteredParserPlugin::Other(_) => {}
      }
    }
    define_hooks.push(Box::new(InitializeEvaluating));
    define_hooks.push(Box::new(crate::ESMImportDependencyParserPlugin));
    let drive = JavaScriptParserPluginDrive::new(define_hooks);
    let mut define_build_info = BuildInfo::default();
    let mut edits = DefineEdits {
      source: ReplaceSource::new(Arc::clone(source)),
      runtime_requirements: RuntimeGlobals::empty(),
    };
    let result = self.walk(
      &drive,
      WalkMode::RewriteDefines(&mut edits),
      &mut BuildMeta::default(),
      &mut define_build_info,
      &mut semicolons.clone(),
      ParseMeta::default(),
    )?;
    // Even an identity replacement can become a real edit after a config change.
    build_info
      .value_dependencies
      .extend(define_build_info.value_dependencies);
    if edits.source.replacements().is_empty() {
      return Ok(None);
    }
    if !provide.plugins.is_empty() {
      provide.record_replacements(&edits.source);
    }
    Ok(Some(DefineRewrite {
      source: edits.source.boxed(),
      warnings: result.warning_diagnostics,
      runtime_requirements: edits.runtime_requirements,
    }))
  }

  pub fn scan_dependencies(
    &self,
    plugins: impl Iterator<Item = BoxJavascriptParserPlugin>,
    mode: WalkMode<'_>,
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
    self.walk(&drive, mode, build_meta, build_info, semicolons, parse_meta)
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
  let dce = ast.ast.source_type() == swc_next_ecma_ast::SourceType::Module
    && (module_type.is_js_auto() || module_type.is_js_esm())
    && !parser_plugins.iter().any(|plugin| plugin.dce_bailout());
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
    if dce {
      WalkMode::PrepareDce(None)
    } else {
      WalkMode::CollectDependencies(Default::default())
    },
    build_meta,
    build_info,
    semicolons,
    parse_meta,
  )
}
