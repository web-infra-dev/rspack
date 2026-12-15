use std::{
  borrow::Cow,
  sync::{Arc, LazyLock},
};

use regex::Regex;
use rspack_cacheable::{cacheable, cacheable_dyn, with::Skip};
use rspack_core::{
  AsyncDependenciesBlockIdentifier, BuildInfo, BuildMetaExportsType,
  COLLECTED_TYPESCRIPT_INFO_PARSE_META_KEY, ChunkGraph, CollectedTypeScriptInfo, Compilation,
  DependenciesBlock, Dependency, GenerateContext, Module, ModuleArgument, ModuleCodeTemplate,
  ModuleGraph, ModuleType, ParseContext, ParseResult, ParserAndGenerator, RuntimeGlobals,
  RuntimeGlobalsRenderMode, RuntimeVariable, SideEffectsBailoutItem, SourceType, TemplateContext,
  TemplateReplaceSource,
  diagnostics::map_box_diagnostics_to_module_parse_diagnostics,
  remove_bom, render_init_fragments,
  rspack_sources::{BoxSource, ReplaceSource, Source, SourceExt},
};
use rspack_error::{
  Diagnostic, Error, IntoTWithDiagnosticArray, Result, Severity as RspackSeverity,
  TWithDiagnosticArray,
};
use rspack_util::swc::RspackComments;
use rustc_hash::FxHashSet;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{
  Ast, AstCtx, Diagnostic as SwcDiagnostic, GetSpan, Lang, NodeId, NodeKindData,
  Severity as SwcSeverity, SourceType as SwcSourceType, Span,
};
use swc_next_ecma_parser::{
  CommentMode, Options, ParseReturn, Parser, Token, TokenParserConfig, TokenTag,
};
use swc_next_ecma_semantic::{AnalyzeOptions, Semantic, SemanticReturn, SyntaxChecks, analyze};

use crate::{
  BoxJavascriptParserPlugin,
  define_plugin::{DefineParserPlugin, DefineTable, LiteralPlan},
  dependency::{ESMAcceptDependency, ESMCompatibilityDependency},
  provide_plugin::{ProvideHooks, ProvideParserPlugin},
  visitors::{DefineRewrite, ParsedJavaScriptAst, ScanContext, ScanDependenciesResult, WalkMode},
};

#[derive(Debug)]
pub struct ParserRuntimeRequirementsData {
  pub render_mode: RuntimeGlobalsRenderMode,
  pub context: &'static str,
  pub module: Arc<str>,
  pub rspack_module: &'static str,
  pub exports: Arc<str>,
  pub require: Arc<str>,
  pub compatibility_runtime_scope: Arc<str>,
  pub require_regex: &'static LazyLock<Regex>,
  pub module_cache: Arc<str>,
  pub entry_module_id: Arc<str>,
}

static LEGACY_REQUIRE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new("__webpack_require__\\s*(!?\\.)").expect("should init `REQUIRE_FUNCTION_REGEX`")
});

struct AnalyzedModule<'a> {
  literals: Option<LiteralPlan>,
  ast: AstCtx<'a>,
  semantic: Semantic<'a>,
  semicolons: FxHashSet<u32>,
}

fn parse_and_analyze<'a, 'plugins>(
  allocator: &'a Allocator,
  source: &'a str,
  source_type: SwcSourceType,
  jsx: bool,
  provide: &mut ProvideHooks,
  prepare: impl FnOnce(&Ast<'_>, &mut BuildInfo, &mut ProvideHooks) -> Option<&'plugins DefineTable>,
  build_info: &mut BuildInfo,
) -> std::result::Result<AnalyzedModule<'a>, Vec<SwcDiagnostic>> {
  let ParseReturn {
    ast,
    tokens,
    diagnostics: parse_diagnostics,
  } = Parser::init(
    allocator,
    source,
    Options {
      source_type,
      lang: if jsx { Lang::Jsx } else { Lang::Js },
      preserve_parens: false,
      comments: CommentMode::Flat,
      decode_jsx_html_entities: false,
    },
    TokenParserConfig,
  )
  .parse();

  if !parse_diagnostics.is_empty() {
    return Err(parse_diagnostics);
  }

  // Keep the legacy SWC parser's permissive behavior for these semantic checks.
  let check_syntax = SyntaxChecks::all()
    - SyntaxChecks::REDECLARATIONS
    - SyntaxChecks::TS_IMPORT_ALIAS_CONFLICTS
    - SyntaxChecks::REGEXP_LITERALS
    - SyntaxChecks::PRIVATE_NAME_REFERENCES
    - SyntaxChecks::DUPLICATE_PRIVATE_NAMES
    - SyntaxChecks::DELETE_PRIVATE_FIELDS
    - SyntaxChecks::SUPER_CALLS
    - SyntaxChecks::FUNCTION_DECLARATIONS
    - SyntaxChecks::CLASS_MEMBER_NAMES
    - SyntaxChecks::STRICT_BINDING_NAMES
    - SyntaxChecks::STRICT_ASSIGNMENT_TARGETS
    - SyntaxChecks::DUPLICATE_EXPORTS
    - SyntaxChecks::UNRESOLVED_EXPORTS
    - SyntaxChecks::CONTINUE_STATEMENTS
    - SyntaxChecks::BREAK_STATEMENTS
    - SyntaxChecks::AWAIT_EXPRESSIONS
    - SyntaxChecks::YIELD_EXPRESSIONS;
  let SemanticReturn {
    semantic,
    diagnostics: semantic_diagnostics,
  } = analyze(ast, AnalyzeOptions { check_syntax });
  // SAFETY: The scanner only reads nodes and tokens from this parsed AST.
  let tree = unsafe { semantic.ctx().ast() };
  // Match only free roots. Fuse validation of their expression positions
  // into the existing semicolon scan. No partial plan escapes this function.
  let table = prepare(tree, build_info, provide);
  let mut pending = table.and_then(DefineTable::literal_scan);
  let index_provide = provide.begin_index();
  if pending.is_some() || index_provide {
    for entry in semantic.semantic().iter_references() {
      let reference = entry.reference;
      if reference.symbol.is_some() {
        continue;
      }
      let name = tree.get_utf8(reference.name);
      if let Some(scan) = &mut pending {
        scan.reference(reference.node, name);
      }
      if index_provide {
        provide.reference(name, tree.span(reference.node).start);
      }
    }
    provide.finish_index();
  }
  let mut semicolons = Default::default();
  let scanner = &mut AstScanner::new(&mut semicolons, &tokens);
  let diagnostics = if let Some(scan) = pending.as_mut().filter(|scan| scan.has_pending()) {
    scanner.scan_with(tree, |node| scan.visit(tree, node))
  } else {
    scanner.scan(tree)
  };
  if !diagnostics.is_empty() {
    return Err(diagnostics);
  }
  let literals = pending.and_then(|scan| scan.finish(build_info));
  if !semantic_diagnostics.is_empty() {
    return Err(semantic_diagnostics);
  }

  let (ast, semantic) = semantic.into_parts();
  Ok(AnalyzedModule {
    literals,
    ast,
    semantic,
    semicolons,
  })
}

fn append_swc_next_diagnostics(
  diagnostics: &mut Vec<Diagnostic>,
  source: &str,
  errors: impl IntoIterator<Item = swc_next_ecma_ast::Diagnostic>,
) {
  let mut visited = FxHashSet::default();
  let mut shared_source = None;
  diagnostics.extend(errors.into_iter().filter_map(|diagnostic| {
    let span = diagnostic.span;
    if !visited.insert((span.start, span.end)) {
      return None;
    }
    let source = shared_source.get_or_insert_with(|| Arc::<str>::from(source));
    let mut error = Error::from_shared_source(
      Some(source.clone()),
      span.start as usize,
      span.end as usize,
      "JavaScript parse error".to_string(),
      diagnostic.message.into_owned(),
    );
    error.severity = match diagnostic.severity {
      SwcSeverity::Error => RspackSeverity::Error,
      SwcSeverity::Warning => RspackSeverity::Warning,
      SwcSeverity::Hint | SwcSeverity::Info => RspackSeverity::Warning,
    };
    Some(error.into())
  }));
}

impl ParserRuntimeRequirementsData {
  pub fn new(runtime_template: &ModuleCodeTemplate) -> Self {
    let require_name =
      runtime_template.render_runtime_globals_without_adding(&RuntimeGlobals::REQUIRE);
    let compatibility_runtime_scope = runtime_template.render_runtime_scope();
    let module_name =
      runtime_template.render_runtime_globals_without_adding(&RuntimeGlobals::MODULE);
    let exports_name =
      runtime_template.render_runtime_globals_without_adding(&RuntimeGlobals::EXPORTS);
    let module_cache_name =
      runtime_template.render_runtime_globals_without_adding(&RuntimeGlobals::MODULE_CACHE);
    let entry_module_id_name =
      runtime_template.render_runtime_globals_without_adding(&RuntimeGlobals::ENTRY_MODULE_ID);
    let context_name = runtime_template.render_runtime_variable(&RuntimeVariable::Context);
    let rspack_module_name = runtime_template.render_runtime_variable(&RuntimeVariable::Module);
    Self {
      render_mode: runtime_template.render_mode(),
      require_regex: &LEGACY_REQUIRE_REGEX,
      context: context_name,
      module: module_name,
      rspack_module: rspack_module_name,
      exports: exports_name,
      require: require_name,
      compatibility_runtime_scope,
      module_cache: module_cache_name,
      entry_module_id: entry_module_id_name,
    }
  }

  pub fn module_argument(&self, module_argument: &ModuleArgument) -> String {
    match module_argument {
      ModuleArgument::Module => self.module.to_string(),
      ModuleArgument::RspackModule => self.rspack_module.to_string(),
    }
  }
}

pub(crate) enum RegisteredParserPlugin {
  Define(Arc<DefineTable>),
  Provide(ProvideParserPlugin),
  Other(BoxJavascriptParserPlugin),
}

#[cacheable]
#[derive(Default)]
pub struct JavaScriptParserAndGenerator {
  #[cacheable(with=Skip)]
  parser_plugins: Vec<RegisteredParserPlugin>,
  #[cacheable(with=Skip)]
  dce_disabled: bool,
}

impl std::fmt::Debug for JavaScriptParserAndGenerator {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("JavaScriptParserAndGenerator")
      .field("parser_plugins", &"...")
      .finish()
  }
}

impl JavaScriptParserAndGenerator {
  pub(crate) fn concatenation_bailout_reason(
    &self,
    module: &dyn rspack_core::Module,
    allow_empty_commonjs: bool,
  ) -> Option<Cow<'static, str>> {
    // https://github.com/webpack/webpack/blob/b9fb99c63ca433b24233e0bbc9ce336b47872c08/lib/javascript/JavascriptGenerator.js#L65-L74
    // Only ESM eligibility may be skipped for a validated empty CommonJS candidate.
    // All other bailouts stay on the ordinary concatenation path.
    if !allow_empty_commonjs
      && (module.build_meta().exports_type() != BuildMetaExportsType::Namespace
        || !module
          .build_result()
          .presentational_dependencies
          .iter()
          .any(|dep| dep.as_any().is::<ESMCompatibilityDependency>()))
    {
      return Some("Module is not an ECMAScript module".into());
    }

    if let Some(bailout) = module.build_info().module_concatenation_bailout.as_deref() {
      return Some(format!("Module uses {bailout}").into());
    }
    None
  }

  /// Use when a parser plugin can move code out of an unreachable declaration.
  pub fn disable_dce(&mut self) {
    self.dce_disabled = true;
  }

  pub fn add_parser_plugin(&mut self, parser_plugin: BoxJavascriptParserPlugin) {
    self
      .parser_plugins
      .push(RegisteredParserPlugin::Other(parser_plugin));
  }

  pub(crate) fn add_define_plugin(&mut self, definitions: &Arc<DefineTable>) {
    self
      .parser_plugins
      .push(RegisteredParserPlugin::Define(Arc::clone(definitions)));
  }

  pub(crate) fn add_provide_plugin(&mut self, plugin: ProvideParserPlugin) {
    self
      .parser_plugins
      .push(RegisteredParserPlugin::Provide(plugin));
  }

  fn source_block(
    &self,
    compilation: &Compilation,
    block_id: &AsyncDependenciesBlockIdentifier,
    source: &mut TemplateReplaceSource,
    context: &mut TemplateContext,
  ) {
    let module_graph = compilation.get_module_graph();
    let block = module_graph
      .block_by_id(block_id)
      .expect("should have block");
    //    let block = block_id.expect_get(compilation);
    block.get_dependencies().iter().for_each(|dependency| {
      self.source_dependency(compilation, dependency.as_ref(), source, context)
    });
    block
      .get_blocks()
      .iter()
      .for_each(|block_id| self.source_block(compilation, block_id, source, context));
  }

  fn source_dependency(
    &self,
    compilation: &Compilation,
    dependency: &dyn Dependency,
    source: &mut TemplateReplaceSource,
    context: &mut TemplateContext,
  ) {
    if let Some(dependency) = dependency.as_dependency_code_generation() {
      if let Some(template) = dependency
        .dependency_template()
        .and_then(|template_type| compilation.get_dependency_template(template_type))
      {
        template.render(dependency, source, context)
      } else {
        panic!(
          "Can not find dependency template of {:?}",
          dependency.dependency_template()
        );
      }
    }
  }
}

static SOURCE_TYPES: &[SourceType; 1] = &[SourceType::JavaScript];

#[cacheable_dyn]
#[async_trait::async_trait]
impl ParserAndGenerator for JavaScriptParserAndGenerator {
  fn source_types(&self, _module: &dyn Module, _module_graph: &ModuleGraph) -> &[SourceType] {
    SOURCE_TYPES
  }

  fn size(&self, module: &dyn Module, _source_type: Option<&SourceType>) -> f64 {
    module
      .build_result()
      .source
      .as_ref()
      .map_or(0, |source| source.size()) as f64
  }

  #[tracing::instrument("JavaScriptParser:parse", skip_all,fields(
    resource = parse_context.resource_data.resource()
  ))]
  async fn parse<'a>(
    &mut self,
    parse_context: ParseContext<'a>,
  ) -> Result<TWithDiagnosticArray<ParseResult>> {
    let ParseContext {
      source,
      module_type,
      module_layer,
      resource_data,
      compiler_options,
      value_cache_versions,
      runtime_template,
      factory_meta,
      build_info,
      build_meta,
      module_identifier,
      loaders,
      module_parser_options,
      mut parse_meta,
      ..
    } = parse_context;
    let mut diagnostics: Vec<Diagnostic> = vec![];

    if let Some(collected_ts_info) = parse_meta.remove(COLLECTED_TYPESCRIPT_INFO_PARSE_META_KEY)
      && let Ok(collected_ts_info) = collected_ts_info
        .into_any()
        .downcast::<CollectedTypeScriptInfo>()
    {
      build_info.type_reexports_presence = module_parser_options
        .and_then(|options| options.get_javascript())
        .and_then(|options| options.type_reexports_presence)
        .unwrap_or_default();
      build_info.collected_typescript_info = Some(collected_ts_info);
    }

    let default_with_diagnostics = |source: Arc<dyn Source>, diagnostics: Vec<Diagnostic>| {
      Ok(
        ParseResult {
          source,
          dependencies: vec![],
          blocks: vec![],
          presentational_dependencies: vec![],
          code_generation_dependencies: vec![],
          side_effects_bailout: None,
        }
        .with_diagnostic(map_box_diagnostics_to_module_parse_diagnostics(
          diagnostics,
          loaders,
        )),
      )
    };

    let original_source = remove_bom(source);

    let jsx = module_parser_options
      .and_then(|options| options.get_javascript())
      .and_then(|options| options.jsx)
      .unwrap_or(false);

    let source_type = match module_type {
      ModuleType::JsEsm => SwcSourceType::Module,
      ModuleType::JsDynamic => SwcSourceType::CommonJs,
      _ => SwcSourceType::Unambiguous,
    };
    let parser_runtime_requirements = ParserRuntimeRequirementsData::new(runtime_template);
    let mut rewrite: Option<DefineRewrite> = None;
    let mut provide = ProvideHooks::default();
    let mut allow_dce = !self.dce_disabled && (module_type.is_js_auto() || module_type.is_js_esm());
    let scan_result = loop {
      let source = rewrite
        .as_ref()
        .map_or(&original_source, |rewrite| &rewrite.source);
      let source_string = source.source().into_string_lossy();
      let allocator = Allocator::new();
      let AnalyzedModule {
        ast,
        semantic,
        mut semicolons,
        literals,
      } = match parse_and_analyze(
        &allocator,
        &source_string,
        source_type,
        jsx,
        &mut provide,
        |tree, build_info, provide| {
          if !allow_dce || rewrite.is_some() || tree.source_type() != SwcSourceType::Module {
            return None;
          }
          // Both walks can omit hooks whose names cannot occur in the input.
          // Bindings and control flow still decide every actual match.
          self.parser_plugins.retain(|plugin| match plugin {
            RegisteredParserPlugin::Define(table) if !table.may_match(&source_string) => {
              DefineParserPlugin::track_keys(build_info, value_cache_versions);
              false
            }
            RegisteredParserPlugin::Provide(plugin) => {
              if !plugin.may_match(&source_string) {
                return false;
              }
              provide.plugins.push(plugin.clone());
              true
            }
            _ => true,
          });

          // Overlapping hooks can change which replacement wins. Let the
          // original plugin drive handle multiple active tables or a shared root.
          let mut definitions = self
            .parser_plugins
            .iter()
            .filter_map(|plugin| match plugin {
              RegisteredParserPlugin::Define(table) => Some(table),
              _ => None,
            });
          let table = definitions.next()?;
          if definitions.next().is_some() || provide.plugins.iter().any(|p| p.conflicts(table)) {
            return None;
          }
          Some(table.as_ref())
        },
        build_info,
      ) {
        Ok(parsed) => parsed,
        Err(errors) => {
          if rewrite.is_some() {
            rewrite = None;
            // DefinePlugin normally substitutes source during code generation. If the
            // replacement cannot be parsed, preserve that behavior and its diagnostics.
            allow_dce = false;
            continue;
          }
          append_swc_next_diagnostics(&mut diagnostics, &source_string, errors);
          return default_with_diagnostics(Arc::clone(source), diagnostics);
        }
      };
      // SAFETY: The dependency scan keeps handles with their owning AST and does not mutate it.
      let ast = unsafe { ast.ast() };
      let program = ast.root_program();
      let comments = RspackComments::from_ast(ast);
      let parsed_ast = ParsedJavaScriptAst {
        ast,
        comments: &comments,
        semantic: &semantic,
        program,
      };
      let scan = ScanContext {
        source: &source_string,
        ast: &parsed_ast,
        resource_data,
        compiler_options,
        value_cache_versions,
        module_type,
        module_layer,
        factory_meta,
        module_identifier,
        javascript_options: module_parser_options
          .and_then(|p| p.get_javascript())
          .expect("should at least have a global javascript parser options"),
        parser_runtime_requirements: &parser_runtime_requirements,
      };
      let dce = allow_dce && ast.source_type() == SwcSourceType::Module;
      if dce && rewrite.is_none() && literals.is_none() {
        match scan.rewrite_defines(
          source,
          &self.parser_plugins,
          &mut provide,
          build_info,
          &semicolons,
        ) {
          Ok(Some(rewritten)) => {
            // Unhandled syntax and complex Define values keep text replacement semantics.
            rewrite = Some(rewritten);
            continue;
          }
          Ok(None) => {}
          Err(errors) => {
            diagnostics.extend(errors);
            return default_with_diagnostics(Arc::clone(source), diagnostics);
          }
        }
      }
      // Materialized replacements must not expand a second time.
      let plugins = std::mem::take(&mut self.parser_plugins)
        .into_iter()
        .filter_map(|plugin| match plugin {
          RegisteredParserPlugin::Define(_) if rewrite.is_some() => None,
          RegisteredParserPlugin::Define(definitions) => {
            Some(Box::new(DefineParserPlugin::new(definitions)) as BoxJavascriptParserPlugin)
          }
          RegisteredParserPlugin::Provide(plugin) => Some(Box::new(plugin)),
          RegisteredParserPlugin::Other(plugin) => Some(plugin),
        });
      let mode = if dce {
        WalkMode::PrepareDce {
          provide: (!provide.plugins.is_empty()).then_some(&provide),
          literals: literals.as_ref().filter(|plan| !plan.is_empty()),
        }
      } else {
        WalkMode::CollectDependencies(Default::default())
      };
      break scan.scan_dependencies(
        plugins,
        mode,
        build_meta,
        build_info,
        &mut semicolons,
        parse_meta,
      );
    };
    let (source, runtime_requirements) = match rewrite {
      Some(rewrite) => {
        diagnostics.extend(rewrite.warnings);
        (rewrite.source, rewrite.runtime_requirements)
      }
      None => (original_source, RuntimeGlobals::empty()),
    };
    let ScanDependenciesResult {
      dependencies,
      blocks,
      mut presentational_dependencies,
      mut warning_diagnostics,
      mut side_effects_item,
    } = match scan_result {
      Ok(result) => result,
      Err(errors) => {
        diagnostics.extend(errors);
        return default_with_diagnostics(source, diagnostics);
      }
    };
    if !runtime_requirements.is_empty() {
      presentational_dependencies.push(Arc::new(
        rspack_core::RuntimeRequirementsDependency::add_only(runtime_requirements),
      ));
    }
    diagnostics.append(&mut warning_diagnostics);
    let mut side_effects_bailout = None;

    if compiler_options.optimization.side_effects.is_true() {
      let has_side_effects = side_effects_item.is_some();
      build_meta.set_side_effect_free(!has_side_effects);
      if has_side_effects {
        build_info.deferred_pure_checks.clear();
      }
      side_effects_bailout = side_effects_item.take().and_then(|item| -> Option<_> {
        let msg = item.loc?.to_string();
        Some(SideEffectsBailoutItem { msg, ty: item.ty })
      });
    }

    Ok(
      ParseResult {
        source,
        dependencies,
        blocks,
        presentational_dependencies,
        code_generation_dependencies: vec![],
        side_effects_bailout,
      }
      .with_diagnostic(map_box_diagnostics_to_module_parse_diagnostics(
        diagnostics,
        loaders,
      )),
    )
  }

  async fn generate(
    &self,
    source: &BoxSource,
    module: &dyn Module,
    generate_context: &mut GenerateContext,
  ) -> Result<BoxSource> {
    if matches!(
      generate_context.requested_source_type,
      SourceType::JavaScript
    ) {
      let mut source = ReplaceSource::new(source.clone());
      let compilation = generate_context.compilation;
      let mut init_fragments = vec![];
      let presentational_dependencies = &module.build_result().presentational_dependencies;
      let has_esm_accept = compilation.hot
        && presentational_dependencies
          .iter()
          .any(|dep| dep.as_any().is::<ESMAcceptDependency>());
      let mut context = TemplateContext {
        compilation,
        module,
        init_fragments: &mut init_fragments,
        emitted_imports: has_esm_accept.then(Default::default),
        runtime: generate_context.runtime,
        concatenation_scope: generate_context.concatenation_scope.take(),
        data: generate_context.data,
        runtime_template: generate_context.runtime_template,
      };

      module.get_dependencies().iter().for_each(|dependency| {
        self.source_dependency(compilation, dependency.as_ref(), &mut source, &mut context)
      });

      for dependency in presentational_dependencies {
        if let Some(template) = dependency
          .dependency_template()
          .and_then(|template_type| compilation.get_dependency_template(template_type))
        {
          template.render(dependency.as_ref(), &mut source, &mut context)
        } else {
          panic!(
            "Can not find dependency template of {:?}",
            dependency.dependency_template()
          );
        }
      }

      module
        .get_blocks()
        .iter()
        .for_each(|block_id| self.source_block(compilation, block_id, &mut source, &mut context));
      generate_context.concatenation_scope = context.concatenation_scope.take();
      render_init_fragments(source.boxed(), init_fragments, generate_context)
    } else {
      panic!(
        "Unsupported source type: {:?}",
        generate_context.requested_source_type
      )
    }
  }

  fn get_concatenation_bailout_reason(
    &self,
    module: &dyn rspack_core::Module,
    _mg: &ModuleGraph,
    _cg: &ChunkGraph,
  ) -> Option<Cow<'static, str>> {
    self.concatenation_bailout_reason(module, false)
  }
}

/// Collects inserted semicolon positions and rejects syntax unsupported by the
/// legacy parser in a single pass over the flat AST.
pub struct AstScanner<'view> {
  semicolons: &'view mut FxHashSet<u32>,
  tokens: &'view [Token],
}

impl<'view> AstScanner<'view> {
  pub fn new(semicolons: &'view mut FxHashSet<u32>, tokens: &'view [Token]) -> Self {
    Self { semicolons, tokens }
  }

  #[inline]
  fn curr_token(&self, span: Span) -> Option<usize> {
    self
      .tokens
      .binary_search_by(|token| token.span().start.cmp(&span.start))
      .ok()
  }

  #[inline]
  fn next_token(&self, span: Span) -> Option<usize> {
    self
      .tokens
      .binary_search_by(|token| token.span().end.cmp(&span.end))
      .ok()
      .map(|index| index + 1)
  }

  #[inline]
  fn can_insert_semi(&self, token_index: usize) -> bool {
    if token_index == self.tokens.len() {
      return true;
    }
    let token = self.tokens[token_index];
    token.tag() == TokenTag::RightBrace || token.has_line_terminator_before()
  }

  #[inline]
  fn semi(&mut self, span: Span) {
    let Some(index) = self.curr_token(span) else {
      return;
    };
    if index > 0 {
      let previous = self.tokens[index - 1];
      if previous.tag() != TokenTag::Semicolon && self.can_insert_semi(index) {
        self.semicolons.insert(previous.span().end);
      }
    }
  }

  #[inline]
  fn post_semi(&mut self, ast: &Ast<'_>, node: NodeId) {
    let span = ast.span(node);
    // An explicit terminator cannot be an ASI site. Avoid searching the
    // token stream for it during the combined Define and semicolon scan.
    if span.end > 0 && ast.source().as_bytes()[span.end as usize - 1] == b';' {
      return;
    }
    if let Some(index) = self.next_token(span)
      && self.can_insert_semi(index)
    {
      self.semicolons.insert(span.end);
    }
  }

  /// Requires successful parser output before transformations can detach nodes.
  pub fn scan(&mut self, ast: &Ast<'_>) -> Vec<SwcDiagnostic> {
    self.scan_with(ast, |_| {})
  }

  fn scan_with(
    &mut self,
    ast: &Ast<'_>,
    mut visit: impl FnMut(NodeKindData),
  ) -> Vec<SwcDiagnostic> {
    let mut diagnostics = Vec::new();
    for index in 0..ast.node_count() {
      let node = NodeId::from_raw_unchecked(index as u32);
      let data = ast.kind_data(node);
      visit(data);
      match data {
        NodeKindData::Decorator(_) => {
          let start = ast.span(node).start;
          diagnostics.push(SwcDiagnostic::error(
            "Decorators are not supported",
            Span::new(start, start + 1),
          ));
        }
        NodeKindData::PropertyDefinition(property) => {
          if property.accessor(ast) {
            diagnostics.push(SwcDiagnostic::error(
              "Auto-accessors are not supported",
              property.key(ast).span(ast),
            ));
          }
          self.post_semi(ast, node);
        }
        NodeKindData::UpdateExpression(_) => self.semi(ast.span(node)),
        NodeKindData::ExpressionStatement(_)
        | NodeKindData::VariableDeclaration(_)
        | NodeKindData::ContinueStatement(_)
        | NodeKindData::BreakStatement(_)
        | NodeKindData::ReturnStatement(_)
        | NodeKindData::ThrowStatement(_)
        | NodeKindData::YieldExpression(_)
        | NodeKindData::ImportDeclaration(_)
        | NodeKindData::ExportNamedDeclaration(_)
        | NodeKindData::ExportDefaultDeclaration(_)
        | NodeKindData::ExportAllDeclaration(_)
        | NodeKindData::DebuggerStatement(_) => self.post_semi(ast, node),
        _ => {}
      }
    }
    diagnostics
  }
}
