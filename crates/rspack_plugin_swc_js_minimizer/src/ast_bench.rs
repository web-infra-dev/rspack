//! Phase 0 only. The explicit benchmark switch requests Next's default
//! compressor and mangler, not a translation of arbitrary Terser options.
use rspack_core::rspack_sources::{
  MapOptions, Source, SourceMap, SourceMapSource, SourceMapSourceOptions,
};
use rspack_javascript_compiler::TransformOutput;
use swc_next_allocator::Allocator;
use swc_next_ecma_ast::{AstCtx, CommentKind, NodeKind, SourceType};
use swc_next_ecma_codegen::{Options as PrintOptions, generate};
use swc_next_ecma_minifier::Minifier;
use swc_next_ecma_parser::{CommentMode, NoTokenParserConfig, Options, Parser};
use swc_next_ecma_semantic::analyze;

use super::{FxHashSet, NormalizedExtractComments};

pub(super) const VERSION: &str = "ast-bench:next-0.11.0:v5";

fn minify_program(
  tree: &mut AstCtx<'_>,
  options: &super::MinimizerOptions,
  input_map: Option<&SourceMap>,
) -> Option<TransformOutput> {
  const NAME: &str = "rspack-ast-input.js";
  // Do not introduce newer syntax than the requested output target.
  let target = match options.ecma {
    super::TerserEcmaVersion::Num(5) => 5,
    super::TerserEcmaVersion::Num(6) => 2015,
    super::TerserEcmaVersion::Num(year @ 2015..=2024) => year as u16,
    _ => return None,
  };
  let bytes = tree.source().len();
  tracing::info_span!(target: "rspack_ast", "next.optimize", bytes = bytes).in_scope(|| {
    let pure_funcs = options
      .compress
      .as_ref()
      .unwrap_as_option(|_| None)
      .map(|c| c.pure_funcs.clone())
      .unwrap_or_default();
    Minifier::minify(
      tree,
      swc_next_ecma_minifier::MinifierOptions {
        compress: Some(swc_next_ecma_minifier::CompressOptions {
          target,
          pure_funcs,
          ..Default::default()
        }),
        ..Default::default()
      },
    );
  });
  let output =
    tracing::info_span!(target: "rspack_ast", "next.print", bytes = bytes).in_scope(|| {
      generate(
        tree,
        PrintOptions {
          minify: true,
          ascii_only: options.format.ascii_only,
          source_map_path: input_map.map(|_| NAME.into()),
          comments: false,
          ..Default::default()
        },
      )
    });
  let code = output.code;
  let map = if let Some(inner) = input_map {
    // Collapse the intermediate map before the result enters either cache.
    // This experiment temporarily copies both texts, but retains neither in the map.
    let outer = output.map?;
    let combined =
      tracing::info_span!(target: "rspack_ast", "next.map", bytes = bytes).in_scope(|| {
        let map = SourceMap::new(
          outer.mappings.into(),
          vec![NAME.to_owned().into()],
          vec![],
          outer
            .names
            .into_iter()
            .map(|s| s.to_owned().into())
            .collect(),
        );
        SourceMapSource::new(SourceMapSourceOptions {
          value: code.clone(),
          name: NAME,
          source_map: map,
          original_source: Some(tree.source().into()),
          inner_source_map: Some(inner.clone()),
          remove_original_source: true,
        })
        .map(&MapOptions::default())
      });
    Some(combined?)
  } else {
    None
  };
  Some(TransformOutput {
    code,
    map,
    diagnostics: Vec::new(),
  })
}

pub(super) fn from_chunk(
  source: &rspack_plugin_javascript::ast_codegen::ChunkSource,
  options: &super::MinimizerOptions,
) -> Option<TransformOutput> {
  if !options.bench_next
    || options
      .compress
      .as_ref()
      .unwrap_as_option(|_| None)
      .is_some_and(|c| !c.pure_funcs.is_empty())
  {
    return None;
  }
  let arena = Allocator::new();
  let mut tree = source.thaw(&arena)?;
  let bytes = source.estimate();
  tracing::info_span!(target: "rspack_ast", "ast.minify", bytes).in_scope(|| {
    let valid = tracing::info_span!(target: "rspack_ast", "next.semantic", bytes)
      .in_scope(|| analyze(&tree, Default::default()).diagnostics.is_empty());
    if !valid {
      return None;
    }
    minify_program(&mut tree, options, None)
  })
}

pub(super) fn from_text(
  input: &str,
  is_module: Option<bool>,
  options: &super::MinimizerOptions,
  input_map: Option<&SourceMap>,
  extract: Option<&NormalizedExtractComments>,
  record: impl FnOnce(FxHashSet<String>),
) -> Option<TransformOutput> {
  let allocator = Allocator::new();
  let source_type = match is_module {
    Some(true) => SourceType::Module,
    Some(false) => SourceType::Script,
    None => SourceType::Unambiguous,
  };
  let parsed = tracing::info_span!(target: "rspack_ast", "next.parse", bytes = input.len())
    .in_scope(|| {
      Parser::init(
        &allocator,
        input,
        Options {
          source_type,
          comments: CommentMode::Flat,
          ..Default::default()
        },
        NoTokenParserConfig,
      )
      .parse()
    });
  if !parsed.diagnostics.is_empty() {
    return None;
  }
  let mut ast = parsed.ast;
  // The target prevents introducing newer syntax, but it does not lower
  // existing private fields in dead code. Classic can eliminate that code.
  if ast.with(|tree| tree.node_kinds().raw.contains(&NodeKind::PrivateIdentifier)) {
    tracing::info!(target: "rspack_ast", "fallback.private");
    return None;
  }
  let valid = tracing::info_span!(target: "rspack_ast", "next.semantic", bytes = input.len())
    .in_scope(|| {
      let analyzed = analyze(&ast, Default::default());
      if !analyzed.diagnostics.is_empty() {
        return false;
      }
      // Next can inline a locally bound callee before honoring pure_funcs.
      // A module-local binding or parameter anywhere is enough to bail out.
      if let Some(compress) = options.compress.as_ref().unwrap_as_option(|_| None)
        && !compress.pure_funcs.is_empty()
      {
        let roots = compress
          .pure_funcs
          .iter()
          .map(|path| path.split_once('.').map_or(path.as_str(), |(root, _)| root))
          .collect::<FxHashSet<_>>();
        let model = analyzed.semantic.semantic();
        if model.iter_scopes().any(|scope| {
          roots
            .iter()
            .any(|root| model.binding(scope.id, root.as_bytes()).is_some())
        }) {
          tracing::info!(target: "rspack_ast", "fallback.bound_pure_func");
          return false;
        }
      }
      true
    });
  if !valid {
    return None;
  }
  let comments = if let Some(extract) = extract {
    let mut comments = FxHashSet::default();
    for comment in ast.comments() {
      let text = comment.text(input)?;
      if extract.matches(text) {
        comments.insert(match comment.kind {
          CommentKind::Line => format!("//{text}"),
          CommentKind::Block => format!("/*{text}*/"),
        });
      }
    }
    Some(comments)
  } else {
    None
  };
  let output = minify_program(&mut ast, options, input_map)?;
  if let Some(comments) = comments {
    record(comments)
  }
  Some(output)
}
