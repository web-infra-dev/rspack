mod options;
mod plugin;

use std::{borrow::Cow, fmt::Debug, sync::Arc};

pub use options::SwcNextLoaderOptions;
pub use plugin::SwcNextLoaderPlugin;
use rspack_core::RunnerContext;
use rspack_error::{Diagnostic, Error, Result, ToStringResultToRspackResultExt, error};
use rspack_hash::RspackHasher;
use rspack_loader_runner::{Identifier, Loader, LoaderContext};
use rspack_paths::{InternedPath, Utf8Path as Path};
use swc_next::{
  BoolOr,
  js::{
    CommentsOption, JsOutput, JsTransformApiOptions,
    transformer::{JsModule, JsModuleType, transform_js_v1},
  },
};
use swc_next_allocator::{Allocator, vec::ArenaVec};
use swc_next_ecma_ast::{Comment, Lang, Severity, SourceType, ffi::ast as ast_ffi};
use swc_next_ecma_codegen::{Options as GeneratorOptions, SourceMap as SwcNextSourceMap, generate};
use swc_next_ecma_parser::{NoTokenParserConfig, Options as ParserOptions, Parser};
use swc_next_ecma_semantic::{
  AnalyzeOptions, SyntaxChecks, analyze, check_syntax, ffi as semantic_ffi,
};
use swc_next_ecma_transformer_v1::Transformer;
use tokio::sync::OnceCell;

use crate::options::to_v1_transformer_options;

pub const SWC_NEXT_LOADER_REQUEST: &str = "builtin:swc-next-loader";
pub const SWC_NEXT_SHORT_LOADER_REQUEST: &str = "builtin:swc-next";

pub const PASS_FLAG_SEMANTIC: u8 = 1 << 0;
const ALL_PASS_FLAGS: u8 = PASS_FLAG_SEMANTIC;
const PLAN_HEADER_SIZE: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedSwcNextPlugin {
  pub path: String,
  pub module_type: Option<String>,
}

#[async_trait::async_trait]
pub trait SwcNextJsPluginHost: Send + Sync + Debug {
  async fn resolve_plan(&self, plugins: Vec<ResolvedSwcNextPlugin>) -> Result<Vec<u8>>;

  async fn run_pass(
    &self,
    plugins: Vec<ResolvedSwcNextPlugin>,
    pass_index: u32,
    source: String,
    ast_buffer: Vec<u8>,
    semantic_buffer: Option<Vec<u8>>,
    source_map: bool,
  ) -> Result<Vec<u8>>;
}

#[derive(Debug, Clone)]
struct PluginPlan {
  after_parse_count: usize,
  passes: Vec<u8>,
}

impl PluginPlan {
  fn decode(bytes: &[u8]) -> Result<Option<Self>> {
    if bytes.is_empty() {
      return Ok(None);
    }
    if bytes.len() < PLAN_HEADER_SIZE {
      return Err(error!(
        "invalid SWC Next plugin plan: expected at least {PLAN_HEADER_SIZE} bytes, got {}",
        bytes.len()
      ));
    }
    let after_parse_count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    let before_codegen_count = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
    let total = after_parse_count + before_codegen_count;
    if bytes.len() != PLAN_HEADER_SIZE + total {
      return Err(error!(
        "invalid SWC Next plugin plan length: expected {}, got {}",
        PLAN_HEADER_SIZE + total,
        bytes.len()
      ));
    }
    if total == 0 {
      return Ok(None);
    }
    let passes = &bytes[PLAN_HEADER_SIZE..];
    for (index, &flags) in passes.iter().enumerate() {
      if flags & !ALL_PASS_FLAGS != 0 {
        return Err(error!(
          "invalid SWC Next plugin pass flags at index {index}: {flags}"
        ));
      }
    }
    Ok(Some(Self {
      after_parse_count,
      passes: passes.to_vec(),
    }))
  }

  #[inline]
  fn after_parse(&self) -> &[u8] {
    &self.passes[..self.after_parse_count]
  }

  #[inline]
  fn before_codegen(&self) -> &[u8] {
    &self.passes[self.after_parse_count..]
  }

  #[inline]
  fn before_codegen_base_index(&self) -> u32 {
    self.after_parse_count as u32
  }
}

#[derive(Debug)]
pub struct SwcNextLoader {
  request: Identifier,
  options: Arc<SwcNextLoaderOptions>,
  resolved_plugins: Arc<Vec<ResolvedSwcNextPlugin>>,
  build_dependencies: Vec<InternedPath>,
  plugin_host: Option<Arc<dyn SwcNextJsPluginHost>>,
  cached_plan: Arc<OnceCell<Option<PluginPlan>>>,
}

impl SwcNextLoader {
  pub fn new(
    request: Identifier,
    options: SwcNextLoaderOptions,
    resolved_plugins: Vec<ResolvedSwcNextPlugin>,
    build_dependencies: Vec<InternedPath>,
    plugin_host: Option<Arc<dyn SwcNextJsPluginHost>>,
  ) -> Self {
    Self {
      request,
      options: Arc::new(options),
      resolved_plugins: Arc::new(resolved_plugins),
      build_dependencies,
      plugin_host,
      cached_plan: Arc::new(OnceCell::new()),
    }
  }

  async fn get_plugin_plan(
    &self,
    host: &Arc<dyn SwcNextJsPluginHost>,
  ) -> Result<&Option<PluginPlan>> {
    self
      .cached_plan
      .get_or_try_init(|| async {
        let plan_bytes = host.resolve_plan((*self.resolved_plugins).clone()).await?;
        PluginPlan::decode(&plan_bytes)
      })
      .await
  }

  async fn transform_with_js_plugins(
    &self,
    source: &str,
    options: JsTransformApiOptions,
    plan: &PluginPlan,
    host: &Arc<dyn SwcNextJsPluginHost>,
  ) -> Result<JsOutput> {
    let source_utf16_len = source.encode_utf16().count();
    let source_map = options.source_map.unwrap_or(false);
    let parser_config = options.parser.unwrap_or_default();
    let output_comments = options.comments.unwrap_or(CommentsOption::All);
    let lang = {
      let inferred = options.filename.as_deref().map(Lang::from_path);
      let explicit = parser_config.lang.map(Into::into);
      explicit.or(inferred).unwrap_or_default()
    };
    let transform = {
      let mut transform = options.transformer.unwrap_or_default();
      let typescript = BoolOr::Bool(lang.is_typescript());
      let jsx = BoolOr::Bool(lang.is_jsx());
      transform.typescript.get_or_insert(typescript);
      transform.jsx.get_or_insert(jsx);
      transform
    };

    let build_parser_options = || {
      let jsx_enabled = !matches!(&transform.jsx, None | Some(BoolOr::Bool(false)));
      let typescript_enabled = !matches!(&transform.typescript, None | Some(BoolOr::Bool(false)));
      let amd_enabled = matches!(
        transform.module.map(JsModule::module_type),
        Some(JsModuleType::Amd)
      );
      let collect_pragmas = parser_config.comments.is_none()
        && (jsx_enabled || (typescript_enabled && lang.is_jsx()) || amd_enabled);
      let parser_comments = if collect_pragmas {
        CommentsOption::All
      } else {
        parser_config.comments.unwrap_or(output_comments)
      };
      let source_type = {
        let inferred = options.filename.as_deref().map(SourceType::from_path);
        let explicit = parser_config.source_type.map(Into::into);
        explicit.or(inferred).unwrap_or_default()
      };
      ParserOptions {
        source_type,
        lang,
        comments: parser_comments.into(),
        ..parser_config.into()
      }
    };

    let semantic_errors = parser_config.semantic_errors.unwrap_or(false);
    let mut output = JsOutput::default();

    // Phase 1 & 2: Parse + afterParse plugin passes (keeping !Send Allocator strictly inside sync blocks).
    let after_parse_result: Option<(Vec<u8>, Vec<Comment>)> = if !plan.after_parse().is_empty() {
      let first_needs_semantic = (plan.after_parse()[0] & PASS_FLAG_SEMANTIC) != 0;
      let reuse_initial_analysis = semantic_errors && first_needs_semantic;

      let initial = {
        let allocator = Allocator::default();
        let parser = Parser::init(
          &allocator,
          source,
          build_parser_options(),
          NoTokenParserConfig,
        );
        let parsed = parser.parse();
        output.diagnostics.extend(parsed.diagnostics);
        if has_errors(&output.diagnostics) {
          return Ok(output);
        }
        let ast = parsed.ast;

        if semantic_errors && !reuse_initial_analysis {
          output
            .diagnostics
            .extend(check_syntax(&ast, SyntaxChecks::all()));
          if has_errors(&output.diagnostics) {
            return Ok(output);
          }
        }

        let sem_buf = if first_needs_semantic {
          let check_syntax = if reuse_initial_analysis {
            SyntaxChecks::all()
          } else {
            SyntaxChecks::empty()
          };
          let mut analyzed = analyze(&ast, AnalyzeOptions { check_syntax });
          if reuse_initial_analysis {
            output.diagnostics.append(&mut analyzed.diagnostics);
            if has_errors(&output.diagnostics) {
              return Ok(output);
            }
          }
          Some(serialize_semantic(analyzed.semantic.semantic()))
        } else {
          None
        };

        let saved_comments = ast.comments().to_vec();
        let ast_buf = serialize_ast(&ast, source_utf16_len);
        (ast_buf, sem_buf, saved_comments)
      };

      let (mut ast_buf, mut sem_buf, saved_comments) = initial;
      for (index, &_flags) in plan.after_parse().iter().enumerate() {
        ast_buf = host
          .run_pass(
            (*self.resolved_plugins).clone(),
            index as u32,
            source.to_owned(),
            ast_buf,
            sem_buf.take(),
            source_map,
          )
          .await?;

        if let Some(&next_flags) = plan.after_parse().get(index + 1)
          && (next_flags & PASS_FLAG_SEMANTIC) != 0
        {
          sem_buf = Some(analyze_serialized_ast(&ast_buf, source, source_utf16_len)?);
        }
      }

      Some((ast_buf, saved_comments))
    } else {
      None
    };

    // Phase 3: Built-in SWC Next transformer (and immediate codegen if no beforeCodegen passes).
    enum PostTransform {
      Done,
      BeforeCodegen {
        ast_buf: Vec<u8>,
        sem_buf: Option<Vec<u8>>,
        saved_comments: Vec<Comment>,
      },
    }

    let post_transform = {
      let allocator = Allocator::default();
      let mut ast = if let Some((ast_buf, saved_comments)) = after_parse_result {
        let mut ast = deserialize_ast(&ast_buf, source, source_utf16_len, &allocator)?;
        reattach_comments(&mut ast, &saved_comments, &allocator);
        if semantic_errors {
          output
            .diagnostics
            .extend(check_syntax(&ast, SyntaxChecks::all()));
          if has_errors(&output.diagnostics) {
            return Ok(output);
          }
        }
        ast
      } else {
        let parser = Parser::init(
          &allocator,
          source,
          build_parser_options(),
          NoTokenParserConfig,
        );
        let parsed = parser.parse();
        output.diagnostics.extend(parsed.diagnostics);
        if has_errors(&output.diagnostics) {
          return Ok(output);
        }
        if semantic_errors {
          output
            .diagnostics
            .extend(check_syntax(&parsed.ast, SyntaxChecks::all()));
          if has_errors(&output.diagnostics) {
            return Ok(output);
          }
        }
        parsed.ast
      };

      match to_v1_transformer_options(transform, options.filename.clone()) {
        Ok(transform_options) => {
          let transformed = Transformer::transform(&mut ast, transform_options);
          output.diagnostics.extend(transformed.diagnostics);
          if has_errors(&output.diagnostics) {
            return Ok(output);
          }
        }
        Err(diagnostic) => {
          output.diagnostics.push(diagnostic);
          return Ok(output);
        }
      }

      if plan.before_codegen().is_empty() {
        generate_into_output(
          &mut ast,
          output_comments,
          options.generator,
          source_map,
          options.filename.as_deref(),
          &mut output,
        );
        PostTransform::Done
      } else {
        let first_needs_semantic = (plan.before_codegen()[0] & PASS_FLAG_SEMANTIC) != 0;
        let sem_buf = first_needs_semantic.then(|| {
          let analyzed = analyze(&ast, AnalyzeOptions::default());
          serialize_semantic(analyzed.semantic.semantic())
        });
        let saved_comments = ast.comments().to_vec();
        let ast_buf = serialize_ast(&ast, source_utf16_len);
        PostTransform::BeforeCodegen {
          ast_buf,
          sem_buf,
          saved_comments,
        }
      }
    };

    let (mut ast_buf, mut sem_buf, saved_comments) = match post_transform {
      PostTransform::Done => return Ok(output),
      PostTransform::BeforeCodegen {
        ast_buf,
        sem_buf,
        saved_comments,
      } => (ast_buf, sem_buf, saved_comments),
    };

    // Phase 4: beforeCodegen plugin passes.
    let base_index = plan.before_codegen_base_index();
    for (offset, &_flags) in plan.before_codegen().iter().enumerate() {
      ast_buf = host
        .run_pass(
          (*self.resolved_plugins).clone(),
          base_index + offset as u32,
          source.to_owned(),
          ast_buf,
          sem_buf.take(),
          source_map,
        )
        .await?;

      if let Some(&next_flags) = plan.before_codegen().get(offset + 1)
        && (next_flags & PASS_FLAG_SEMANTIC) != 0
      {
        sem_buf = Some(analyze_serialized_ast(&ast_buf, source, source_utf16_len)?);
      }
    }

    // Phase 5: Final codegen.
    {
      let allocator = Allocator::default();
      let mut ast = deserialize_ast(&ast_buf, source, source_utf16_len, &allocator)?;
      reattach_comments(&mut ast, &saved_comments, &allocator);
      generate_into_output(
        &mut ast,
        output_comments,
        options.generator,
        source_map,
        options.filename.as_deref(),
        &mut output,
      );
    }

    Ok(output)
  }
}

fn has_errors(diagnostics: &[swc_next_ecma_ast::Diagnostic]) -> bool {
  diagnostics
    .iter()
    .any(|diagnostic| diagnostic.severity == Severity::Error)
}

fn serialize_ast(ast: &swc_next_ecma_ast::AstCtx<'_>, source_utf16_len: usize) -> Vec<u8> {
  let size = ast_ffi::buffer_size(ast, &[]);
  let mut buf = vec![0u8; size];
  ast_ffi::serialize_into(ast, &[], &mut buf, source_utf16_len);
  buf
}

fn serialize_semantic(semantic: &swc_next_ecma_semantic::Semantic<'_>) -> Vec<u8> {
  let size = semantic_ffi::buffer_size(semantic);
  let mut buf = vec![0u8; size];
  semantic_ffi::serialize_into(semantic, &mut buf);
  buf
}

fn deserialize_ast<'a>(
  buf: &[u8],
  source: &'a str,
  source_utf16_len: usize,
  allocator: &'a Allocator,
) -> Result<swc_next_ecma_ast::AstCtx<'a>> {
  // SAFETY: Buffer is produced by `@swc-next/protocol/ast/encode` against the same `source`.
  unsafe { ast_ffi::deserialize_owned_with_source(buf, source, source_utf16_len, allocator) }
    .map_err(|err| error!("Failed to deserialize SWC Next AST buffer: {err}"))
}

fn analyze_serialized_ast(buf: &[u8], source: &str, source_utf16_len: usize) -> Result<Vec<u8>> {
  let allocator = Allocator::default();
  let ast = deserialize_ast(buf, source, source_utf16_len, &allocator)?;
  let analyzed = analyze(&ast, AnalyzeOptions::default());
  Ok(serialize_semantic(analyzed.semantic.semantic()))
}

fn reattach_comments<'a>(
  ast: &mut swc_next_ecma_ast::AstCtx<'a>,
  saved_comments: &[Comment],
  allocator: &'a Allocator,
) {
  if !saved_comments.is_empty() {
    let mut comments = ArenaVec::with_capacity_in(saved_comments.len(), allocator);
    comments.extend_from_slice_copy(saved_comments);
    // SAFETY: Comments come from the same original `source`.
    unsafe { ast.ast_mut() }.set_attached_comments(comments);
  }
}

fn generate_into_output(
  ast: &mut swc_next_ecma_ast::AstCtx<'_>,
  output_comments: CommentsOption,
  generator_config: Option<swc_next::js::generator::JsGeneratorConfig>,
  source_map: bool,
  filename: Option<&str>,
  output: &mut JsOutput,
) {
  if output_comments == CommentsOption::None {
    // SAFETY: This AST remains owned by the current transform call.
    unsafe { ast.ast_mut() }.clear_attached_comments();
  }
  let mut generator = GeneratorOptions::from(generator_config.unwrap_or_default());
  let filename = filename.unwrap_or("input.js");
  generator.source_map_path = source_map.then(|| filename.into());
  generator.comments = output_comments == CommentsOption::All;
  let generated = generate(ast, generator);
  output.code = generated.code;
  output.map = generated.map.map(SwcNextSourceMap::into_owned);
}

#[async_trait::async_trait]
impl Loader<RunnerContext> for SwcNextLoader {
  fn request(&self) -> Cow<'_, str> {
    Cow::Borrowed(self.request.as_str())
  }

  fn build_dependencies(&self) -> &[InternedPath] {
    &self.build_dependencies
  }

  fn etag(&self, context: &RunnerContext, hasher: &mut RspackHasher) {
    rspack_hash::rspack_hash_object!(hasher, {
      "source_map_kind" => context.source_map_kind.bits(),
    });
  }

  #[tracing::instrument("loader:builtin-swc-next", skip_all, fields(
    perfetto.track_name = "loader:builtin-swc-next",
    perfetto.process_name = "Loader Analysis",
    resource = loader_context.resource(),
  ))]
  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    let resource_path = loader_context.resource_path().unwrap_or(Path::new(""));
    let source_map_enabled = loader_context.context.source_map_kind.enabled();
    let api_options = self
      .options
      .to_api_options(resource_path.as_str().to_owned(), source_map_enabled);
    let source = content.into_string_lossy();

    let output = if self.resolved_plugins.is_empty() {
      transform_js_v1(&source, api_options)
    } else {
      let host = self.plugin_host.as_ref().ok_or_else(|| {
        error!(
          "builtin:swc-next-loader plugins require parallel-v2 JS worker host, which is unavailable"
        )
      })?;
      if let Some(plan) = self.get_plugin_plan(host).await? {
        self
          .transform_with_js_plugins(&source, api_options, plan, host)
          .await?
      } else {
        transform_js_v1(&source, api_options)
      }
    };

    let mut fatal_errors = Vec::new();
    for diagnostic in output.diagnostics {
      if diagnostic.severity == Severity::Error {
        fatal_errors.push(diagnostic.message.to_string());
      } else {
        loader_context.emit_diagnostic(
          Diagnostic::from(Error::warning(diagnostic.message.to_string()))
            .with_title(SWC_NEXT_LOADER_REQUEST),
        );
      }
    }

    if !fatal_errors.is_empty() {
      return Err(error!(
        "builtin:swc-next-loader failed:\n{}",
        fatal_errors.join("\n")
      ));
    }

    let map = output
      .map
      .map(|sm| {
        let json = sm.to_json_string(Some(&source));
        rspack_core::rspack_sources::SourceMap::from_json(json).to_rspack_result()
      })
      .transpose()?;

    let additional_data = loader_context.take_additional_data();
    loader_context.finish_with((output.code, map, additional_data));
    Ok(())
  }
}
