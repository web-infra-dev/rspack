#![allow(clippy::too_many_arguments)]

use std::sync::LazyLock;

use rspack_core::{
  ChunkGroupKind, ChunkInitFragments, ChunkUkey, CodeGenerationDataFilename, Compilation,
  CompilationOptimizeChunks, CompilationParams, CompilerCompilation, DependenciesBlock, Dependency,
  DependencyId, DependencyType, Filename, ImportMetaKnownProperties, JavascriptParserUrl, Module,
  ModuleType, NormalModuleFactoryParser, ParserAndGenerator, ParserOptions, PathData, Plugin,
  PublicPath, RuntimeCodeTemplate, RuntimeGlobals, RuntimeSpec, SourceType, URLStaticMode,
  get_css_chunk_filename_template, get_js_chunk_filename_template, get_undo_path,
  incremental::Mutation,
  rspack_sources::{BoxSource, ReplaceSource, SourceExt},
};
use rspack_error::Result;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{concat_string, placeholder::PlaceholderFinder};
use rustc_hash::FxHashSet;

use crate::{
  JavascriptModulesRenderModuleContent, JsPlugin, RenderSource,
  dependency::{
    URL_STATIC_PLACEHOLDER, WORKER_STATIC_URL_PLACEHOLDER, WorkerDependency,
    get_dependency_entry_chunk, is_url_value_module, url_entry_has_js,
  },
  parser_and_generator::JavaScriptParserAndGenerator,
};

static URL_STATIC_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(URL_STATIC_PLACEHOLDER));
static WORKER_STATIC_URL_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(WORKER_STATIC_URL_PLACEHOLDER));

#[plugin]
#[derive(Debug, Default)]
pub struct URLPlugin {}

async fn get_chunk_output_path(
  compilation: &Compilation,
  chunk_ukey: ChunkUkey,
  filename_template: &Filename,
  source_type: SourceType,
) -> Result<String> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(&chunk_ukey);

  compilation
    .get_path(
      filename_template,
      PathData::default()
        .chunk(chunk_ukey, compilation)
        .chunk_hash_optional(chunk.rendered_hash(
          &compilation.chunk_hashes_artifact,
          compilation.options.output.hash_digest_length,
        ))
        .chunk_id_optional(chunk.id().map(|id| id.as_str()))
        .chunk_name_optional(chunk.name_for_filename_template())
        .content_hash_optional(chunk.rendered_content_hash_by_source_type(
          &compilation.chunk_hashes_artifact,
          &source_type,
          compilation.options.output.hash_digest_length,
        ))
        .runtime(chunk.runtime().as_str()),
    )
    .await
}

async fn get_js_chunk_output_path(
  compilation: &Compilation,
  chunk_ukey: ChunkUkey,
) -> Result<String> {
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(&chunk_ukey);
  let filename_template = get_js_chunk_filename_template(
    chunk,
    &compilation.options.output,
    &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
  );
  get_chunk_output_path(
    compilation,
    chunk_ukey,
    &filename_template,
    SourceType::JavaScript,
  )
  .await
}

async fn get_url_entry_output_path(
  compilation: &Compilation,
  dependency_id: &DependencyId,
  chunk_ukey: ChunkUkey,
) -> Result<String> {
  let module_graph = compilation.get_module_graph();
  let target_module = module_graph
    .get_module_by_dependency_id(dependency_id)
    .expect("URL entry should have a target module");
  if url_entry_has_js(target_module.as_ref(), module_graph) {
    get_js_chunk_output_path(compilation, chunk_ukey).await
  } else {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(&chunk_ukey);
    let filename_template = get_css_chunk_filename_template(
      chunk,
      &compilation.options.output,
      &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
    );
    get_chunk_output_path(compilation, chunk_ukey, filename_template, SourceType::Css).await
  }
}

fn is_inlineable_url_dependency(dependency: &dyn Dependency) -> bool {
  matches!(
    dependency.dependency_type(),
    DependencyType::NewUrl | DependencyType::RequireResolve | DependencyType::ImportMetaResolve
  )
}

// Run before chunk optimizers see temporary URL asset entries. Asset/value
// exports must be synchronously available in each referencing chunk.
#[plugin_hook(CompilationOptimizeChunks for URLPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_BASIC - 1)]
async fn optimize_chunks(&self, compilation: &mut Compilation) -> Result<Option<bool>> {
  let moves = {
    let module_graph = compilation.get_module_graph();
    let graph = &compilation.build_chunk_graph_artifact;
    if graph.async_entrypoints.is_empty() {
      return Ok(None);
    }

    let mut moves = Vec::new();
    for &entry_ukey in &graph.async_entrypoints {
      let group = graph.chunk_group_by_ukey.expect_get(&entry_ukey);
      if !matches!(group.kind, ChunkGroupKind::Entrypoint { .. }) {
        continue;
      }
      let [entry_chunk] = group.chunks.as_slice() else {
        continue;
      };
      let chunk_modules = graph.chunk_graph.get_chunk_modules_identifier(entry_chunk);
      if chunk_modules.len() > 1 {
        continue;
      }
      let chunk_module = chunk_modules.iter().next().copied();
      if let Some(module_id) = chunk_module
        && !module_graph
          .module_by_identifier(&module_id)
          .is_some_and(|module| is_url_value_module(module.as_ref()))
      {
        continue;
      }

      let origins = group.origins();
      if origins.is_empty() {
        continue;
      }

      let mut matched_blocks = FxHashSet::default();
      let mut referencing_chunks = FxHashSet::default();
      let mut valid = true;

      for origin in origins {
        let Some(origin_module) = origin.module else {
          valid = false;
          break;
        };
        let mut origin_matched = false;
        for connection in module_graph.get_outgoing_connections(&origin_module) {
          let Some(block_id) = module_graph.get_parent_block(&connection.dependency_id) else {
            continue;
          };
          if graph
            .chunk_graph
            .get_block_chunk_group(block_id, &graph.chunk_group_by_ukey)
            .is_none_or(|dep_group| dep_group.ukey != entry_ukey)
          {
            continue;
          }
          let block = module_graph.block_by_id_expect(block_id);
          if block.get_dependencies().len() != 1 || !block.get_blocks().is_empty() {
            valid = false;
            break;
          }
          let dependency = module_graph.dependency_by_id(&connection.dependency_id);
          if !is_inlineable_url_dependency(dependency) {
            valid = false;
            break;
          }
          let target_id = *connection.module_identifier();
          if let Some(module_id) = chunk_module
            && target_id != module_id
          {
            valid = false;
            break;
          }
          origin_matched = true;
          matched_blocks.insert(*block_id);
          if matched_blocks.len() > 1 {
            valid = false;
            break;
          }
          for &origin_chunk in graph.chunk_graph.get_module_chunks(origin_module) {
            if origin_chunk == *entry_chunk {
              continue;
            }
            if connection.is_target_active(
              module_graph,
              Some(graph.chunk_by_ukey.expect_get(&origin_chunk).runtime()),
              &compilation.module_graph_cache_artifact,
              &compilation
                .build_module_graph_artifact
                .side_effects_state_artifact,
              &compilation.exports_info_artifact,
            ) {
              referencing_chunks.insert(origin_chunk);
            }
          }
        }
        if !valid || !origin_matched {
          valid = false;
          break;
        }
      }

      if valid
        && matched_blocks.len() == 1
        && (chunk_module.is_some() || referencing_chunks.is_empty())
      {
        moves.push((chunk_module, entry_ukey, *entry_chunk, referencing_chunks));
      }
    }
    moves
  };

  if moves.is_empty() {
    return Ok(None);
  }

  let graph = &mut compilation.build_chunk_graph_artifact;
  let mut removed_entries = FxHashSet::default();
  for (target_module, group_ukey, entry_chunk, referencing_chunks) in moves {
    if let Some(module) = target_module {
      for chunk in referencing_chunks {
        graph.chunk_graph.connect_chunk_and_module(chunk, module);
        if let Some(mut mutations) = compilation.incremental.mutations_write() {
          mutations.add(Mutation::ChunksIntegrate { to: chunk });
        }
      }
    }
    let entry_modules = graph.chunk_graph.get_chunk_entry_modules(&entry_chunk);
    for entry_module in entry_modules {
      graph
        .chunk_graph
        .disconnect_chunk_and_entry_module(&entry_chunk, entry_module);
    }
    if let Some(mut chunk_data) = graph.chunk_by_ukey.remove(&entry_chunk) {
      graph
        .chunk_graph
        .disconnect_chunk(&mut chunk_data, &mut graph.chunk_group_by_ukey);
      if let Some(mut mutations) = compilation.incremental.mutations_write() {
        mutations.add(Mutation::ChunkRemove { chunk: entry_chunk });
      }
    }
    // Keep the block-to-group mapping, as for an optimized-away normal async
    // chunk, but remove the independent runtime and all async entry references.
    graph.chunk_group_by_ukey.expect_get_mut(&group_ukey).kind = ChunkGroupKind::Normal {
      options: Default::default(),
    };
    removed_entries.insert(group_ukey);
  }
  if !removed_entries.is_empty() {
    graph
      .async_entrypoints
      .retain(|entry| !removed_entries.contains(entry));
    let parents: Vec<_> = graph.chunk_group_by_ukey.keys().copied().collect();
    for parent in parents {
      let parent = graph.chunk_group_by_ukey.expect_get_mut(&parent);
      let removed: Vec<_> = parent
        .async_entrypoints_iterable()
        .filter(|entry| removed_entries.contains(entry))
        .copied()
        .collect();
      for entry in removed {
        parent.remove_async_entrypoint(&entry);
      }
    }
  }
  Ok(None)
}

fn is_relative_public_path(public_path: &str) -> bool {
  !public_path.starts_with('/') && url::Url::parse(public_path).is_err()
}

pub async fn replace_static_url_placeholders(
  compilation: &Compilation,
  runtime: Option<&RuntimeSpec>,
  output_path: &str,
  source: BoxSource,
) -> Result<BoxSource> {
  let content = source.source().into_string_lossy().into_owned();
  let mut replace_source = ReplaceSource::new(source);
  let module_graph = compilation.get_module_graph();
  for (range, dep_id) in URL_STATIC_MATCHER.find_numeric(&content) {
    let dep_id: DependencyId = dep_id
      .parse::<u32>()
      .unwrap_or_else(|_| panic!("should be valid dependency id \"{dep_id}\""))
      .into();
    let Some(module) = module_graph.module_identifier_by_dependency_id(&dep_id) else {
      continue;
    };
    if let Some(chunk_ukey) = get_dependency_entry_chunk(compilation, &dep_id) {
      let filename = get_url_entry_output_path(compilation, &dep_id, chunk_ukey).await?;
      replace_source.replace(range.start as u32, range.end as u32, filename, None);
      continue;
    }
    // The asset may be extracted into a shared chunk whose runtime is the union
    // of the referencing chunks' runtimes. Fall back to the unique code generation
    // result when the referencing runtime has no exact entry.
    let codegen_result = compilation
      .code_generation_results
      .try_get(module, runtime)
      .or_else(|_| compilation.code_generation_results.try_get(module, None))?;
    let Some(filename) = codegen_result.data().get::<CodeGenerationDataFilename>() else {
      unreachable!()
    };

    replace_source.replace(
      range.start as u32,
      range.end as u32,
      filename.filename().to_string(),
      None,
    );
  }

  for (range, dep_id) in WORKER_STATIC_URL_MATCHER.find_numeric(&content) {
    let dep_id: DependencyId = dep_id
      .parse::<u32>()
      .unwrap_or_else(|_| panic!("should be valid dependency id \"{dep_id}\""))
      .into();
    let worker_dep = module_graph
      .dependency_by_id(&dep_id)
      .downcast_ref::<WorkerDependency>()
      .expect("should be WorkerDependency");
    let worker_public_path = worker_dep.public_path().to_string();
    let worker_chunk_ukey = module_graph
      .get_parent_block(&dep_id)
      .and_then(|block| {
        compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .get_block_chunk_group(
            block,
            &compilation.build_chunk_graph_artifact.chunk_group_by_ukey,
          )
      })
      .map(|entrypoint| entrypoint.get_entrypoint_chunk())
      .expect("failed to get worker chunk");
    let filename = get_js_chunk_output_path(compilation, worker_chunk_ukey).await?;
    let public_path = if !worker_public_path.is_empty() {
      worker_public_path
    } else if let PublicPath::Filename(public_path) = &compilation.options.output.public_path {
      PublicPath::ensure_ends_with_slash(
        PublicPath::render_filename(compilation, public_path).await,
      )
    } else {
      String::new()
    };
    let undo_path = if is_relative_public_path(&public_path) {
      get_undo_path(
        output_path,
        compilation.options.output.path.to_string(),
        true,
      )
    } else {
      String::new()
    };

    replace_source.replace(
      range.start as u32,
      range.end as u32,
      concat_string!(undo_path, public_path, filename),
      None,
    );
  }

  Ok(replace_source.boxed())
}

#[plugin_hook(CompilerCompilation for URLPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  let hooks = JsPlugin::get_compilation_hooks_mut(compilation.id());
  hooks
    .write()
    .await
    .render_module_content
    .tap(render_module_content::new(self));
  Ok(())
}
#[plugin_hook(NormalModuleFactoryParser for URLPlugin)]
fn normal_module_factory_parser(
  &self,
  _module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>() {
    let options = parser_options
      .and_then(|p| p.get_javascript())
      .expect("should at least have a global javascript parser options");

    if !matches!(options.url, Some(JavascriptParserUrl::Disable)) {
      parser.add_parser_plugin(Box::new(crate::parser_plugin::URLPlugin {
        mode: options.url,
        url_bundle: options.url_bundle.unwrap_or(false),
        import_meta_url_enabled: options
          .import_meta()
          .is_known_property_enabled(ImportMetaKnownProperties::URL),
      }));
    }
  }

  Ok(())
}

#[plugin_hook(JavascriptModulesRenderModuleContent for URLPlugin,tracing=false)]
async fn render_module_content(
  &self,
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  module: &dyn Module,
  render_source: &mut RenderSource,
  _runtime_requirements: &mut RuntimeGlobals,
  _init_fragments: &mut ChunkInitFragments,
  _runtime_template: &RuntimeCodeTemplate,
) -> Result<()> {
  let runtime = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey)
    .runtime();
  let codegen_result = compilation
    .code_generation_results
    .get(&module.identifier(), Some(runtime));
  if codegen_result.data().contains::<URLStaticMode>() {
    // Keep the placeholder replacement future out of the per-module hook future.
    render_source.source = Box::pin(async {
      let output_path = get_js_chunk_output_path(compilation, *chunk_ukey).await?;
      replace_static_url_placeholders(
        compilation,
        Some(runtime),
        &output_path,
        render_source.source.clone(),
      )
      .await
    })
    .await?;
  }
  Ok(())
}

impl Plugin for URLPlugin {
  fn name(&self) -> &'static str {
    "rspack.URLPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .optimize_chunks
      .tap(optimize_chunks::new(self));
    ctx
      .normal_module_factory_hooks
      .parser
      .tap(normal_module_factory_parser::new(self));
    Ok(())
  }
}
