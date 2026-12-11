#![allow(clippy::too_many_arguments)]

use std::borrow::Cow;

use derive_more::Debug;
use futures::future::join_all;
use rspack_core::{
  ChunkGraph, ChunkInitFragments, ChunkUkey, Compilation,
  CompilationAdditionalModuleRuntimeRequirements, CompilationParams, CompilerCompilation,
  ConcatenatedModule, Filename, Module, ModuleIdentifier, NormalModule, PathData, Plugin,
  RuntimeCodeTemplate, RuntimeGlobals,
  rspack_sources::{BoxSource, MapOptions, RawStringSource, Source, SourceExt},
};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rspack_hash::{RspackHash, RspackHashDigest, RspackHasher};
use rspack_hook::{plugin, plugin_hook};
use rspack_plugin_javascript::{
  JavascriptModulesChunkHash, JavascriptModulesInlineInRuntimeBailout,
  JavascriptModulesRenderModuleContent, JsPlugin, RenderSource,
};
use rspack_util::{
  asset_condition::{AssetConditions, AssetConditionsObject, match_object},
  fx_hash::FxDashMap,
  json_stringify_str,
  source_map::SourceMapKind,
};

use crate::{
  ModuleFilenameTemplate, SourceMapDevToolModuleOptionsPlugin,
  SourceMapDevToolModuleOptionsPluginOptions, SourceMapDevToolPluginOptions,
  default_eval_module_filename_template,
  generate_debug_id::generate_debug_id,
  inline_source_map::{append_source_map_data_url, source_map_data_url_size_hint},
  module_filename_helpers::ModuleFilenameHelpers,
  resolve_source_reference,
  source_map_scopes::add_import_binding_scopes,
};

const EVAL_SOURCE_MAP_DEV_TOOL_PLUGIN_NAME: &str = "rspack.EvalSourceMapDevToolPlugin";

#[plugin]
#[derive(Debug)]
pub struct EvalSourceMapDevToolPlugin {
  source_map_kind: SourceMapKind,
  columns: bool,
  no_sources: bool,
  #[debug(skip)]
  module_filename_template: Option<ModuleFilenameTemplate>,
  namespace: String,
  source_root: Option<String>,
  debug_ids: bool,
  scopes: bool,
  ignore_list: Option<AssetConditions>,

  test: Option<AssetConditions>,
  include: Option<AssetConditions>,
  exclude: Option<AssetConditions>,
  // TODO: memory leak if not clear across multiple compilations
  cache: FxDashMap<RspackHashDigest, BoxSource>,
}

impl EvalSourceMapDevToolPlugin {
  pub fn new(options: SourceMapDevToolPluginOptions) -> Self {
    let source_map_kind = options.module_source_map_kind();
    let namespace = options.namespace.unwrap_or_default();

    Self::new_inner(
      source_map_kind,
      options.columns,
      options.no_sources,
      options.module_filename_template,
      namespace,
      options.source_root,
      options.debug_ids,
      options.scopes,
      options.ignore_list,
      options.test,
      options.include,
      options.exclude,
      Default::default(),
    )
  }
}

#[plugin_hook(CompilerCompilation for EvalSourceMapDevToolPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  compilation.import_binding_scopes |= self.scopes && self.columns;
  let hooks = JsPlugin::get_compilation_hooks_mut(compilation.id());
  let mut hooks = hooks.write().await;
  hooks
    .render_module_content
    .tap(render_module_content::new(self));
  hooks.chunk_hash.tap(js_chunk_hash::new(self));
  hooks
    .inline_in_runtime_bailout
    .tap(inline_in_runtime_bailout::new(self));
  Ok(())
}

#[plugin_hook(JavascriptModulesRenderModuleContent for EvalSourceMapDevToolPlugin,tracing=false)]
async fn render_module_content(
  &self,
  compilation: &Compilation,
  chunk: &ChunkUkey,
  module: &dyn Module,
  render_source: &mut RenderSource,
  runtime_requirements: &mut RuntimeGlobals,
  _init_fragments: &mut ChunkInitFragments,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<()> {
  if compilation.options.output.trusted_types.is_some() {
    runtime_requirements.insert(RuntimeGlobals::CREATE_SCRIPT);
  }
  let output_options = &compilation.options.output;
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk);
  let module_hash = compilation
    .code_generation_results
    .get_hash(&module.identifier(), Some(chunk.runtime()))
    .expect("should have codegen results hash in process assets");
  let condition_object = AssetConditionsObject {
    test: self.test.as_ref(),
    include: self.include.as_ref(),
    exclude: self.exclude.as_ref(),
  };

  if module
    .downcast_ref::<NormalModule>()
    .is_some_and(|m| !match_object(&condition_object, m.resource_resolved_data().resource()))
  {
    return Ok(());
  }

  if module
    .downcast_ref::<ConcatenatedModule>()
    .is_some_and(|c| {
      let mg = compilation.get_module_graph();
      let root_id = c.get_root();
      mg.module_by_identifier(&root_id)
        .and_then(|m| m.downcast_ref::<NormalModule>())
        .is_some_and(|m| !match_object(&condition_object, m.resource_resolved_data().resource()))
    })
  {
    return Ok(());
  }

  let origin_source = render_source.source.clone();
  if let Some(cached_source) = self.cache.get(module_hash) {
    render_source.source = cached_source.value().clone();
    return Ok(());
  } else if let Some(mut map) = origin_source.clone().map(&MapOptions::new(self.columns)) {
    if self.scopes && self.columns {
      let references = map
        .sources()
        .iter()
        .map(|source| resolve_source_reference(compilation, source))
        .collect::<Vec<_>>();
      add_import_binding_scopes(
        compilation,
        chunk.runtime(),
        &mut map,
        origin_source.as_ref(),
        &references,
        &mut std::iter::once(module.identifier()),
      );
    }
    let source = {
      let source = origin_source.source().into_string_lossy();

      {
        let modules = map
          .sources()
          .iter()
          .map(|source| resolve_source_reference(compilation, source));
        let path_data = PathData::default()
          .chunk(chunk.ukey(), compilation)
          .chunk_id_optional(chunk.id().map(|id| id.as_str()))
          .chunk_name_optional(chunk.name())
          .chunk_hash_optional(chunk.rendered_hash(
            &compilation.chunk_hashes_artifact,
            compilation.options.output.hash_digest_length,
          ));

        let filename = Filename::from(self.namespace.as_str());
        let namespace = compilation.get_path(&filename, path_data).await?;

        let default_module_filename_template =
          default_eval_module_filename_template(compilation.options.experiments.runtime_mode);
        let module_filename_template = self
          .module_filename_template
          .as_ref()
          .unwrap_or(default_module_filename_template);
        let module_filenames = match module_filename_template {
          ModuleFilenameTemplate::String(s) => modules
            .map(|source_reference| {
              ModuleFilenameHelpers::create_filename_of_string_template(
                &source_reference,
                compilation,
                s,
                output_options,
                &namespace,
                None,
              )
            })
            .collect::<Vec<_>>(),
          ModuleFilenameTemplate::Fn(f) => {
            let modules = modules.collect::<Vec<_>>();
            let features = modules.iter().map(|source_reference| {
              ModuleFilenameHelpers::create_filename_of_fn_template(
                source_reference,
                compilation,
                f,
                output_options,
                &namespace,
                None,
              )
            });
            join_all(features)
              .await
              .into_iter()
              .collect::<Result<Vec<_>>>()?
          }
        };
        let module_filenames =
          ModuleFilenameHelpers::replace_duplicates(module_filenames, |mut filename, _, n| {
            filename.extend(std::iter::repeat_n('*', n));
            filename
          });
        map.set_sources(module_filenames);
      }

      if let Some(asset_conditions) = &self.ignore_list {
        let ignore_list = map
          .sources()
          .iter()
          .enumerate()
          .filter_map(|(idx, source)| {
            if asset_conditions.try_match(source) {
              Some(idx as u32)
            } else {
              None
            }
          })
          .collect::<Vec<_>>();
        map.set_ignore_list(Some(Cow::Owned(ignore_list)));
      }

      if self.no_sources {
        map.set_sources_content(vec![]);
      }

      map.set_source_root(self.source_root.as_ref().map(|s| s.clone().into()));

      let module_ids = &compilation.module_ids_artifact;
      // align with https://github.com/webpack/webpack/blob/3919c844eca394d73ca930e4fc5506fb86e2b094/lib/EvalSourceMapDevToolPlugin.js#L171
      let module_id =
        if let Some(module_id) = ChunkGraph::get_module_id(module_ids, module.identifier()) {
          module_id.as_str()
        } else {
          "unknown"
        };
      let map_file = if module_id.bytes().all(|b| b.is_ascii_digit()) {
        format!("{module_id}.js")
      } else {
        module_id.to_owned()
      };
      map.set_file(Some(map_file.clone().into()));

      if self.debug_ids {
        map.set_debug_id(Some(generate_debug_id(&map_file, source.as_bytes()).into()));
      }
      let module_content = {
        const SOURCE_MAPPING_URL_PREFIX: &str = "\n//# sourceMappingURL=";
        const SOURCE_URL_PREFIX: &str = "\n//# sourceURL=webpack-internal:///";
        const BODY_SUFFIX: &str = "\n\n}";

        let json_size = map.json_size_hint();
        let mut body = String::with_capacity(
          1 + source.len()
            + SOURCE_MAPPING_URL_PREFIX.len()
            + source_map_data_url_size_hint(json_size)
            + SOURCE_URL_PREFIX.len()
            + module_id.len()
            + BODY_SUFFIX.len(),
        );
        body.push('{');
        body.push_str(&source);
        body.push_str(SOURCE_MAPPING_URL_PREFIX);
        append_source_map_data_url(&map, json_size, &mut body).to_rspack_result()?;
        body.push_str(SOURCE_URL_PREFIX);
        body.push_str(module_id);
        body.push_str(BODY_SUFFIX);
        json_stringify_str(&body)
      };
      RawStringSource::from(format!(
        "eval({});",
        if compilation.options.output.trusted_types.is_some() {
          format!(
            "{}({})",
            runtime_template.render_runtime_globals(&RuntimeGlobals::CREATE_SCRIPT),
            module_content
          )
        } else {
          module_content
        }
      ))
      .boxed()
    };
    self.cache.insert(module_hash.clone(), source.clone());
    render_source.source = source;
    return Ok(());
  }
  Ok(())
}

#[plugin_hook(JavascriptModulesChunkHash for EvalSourceMapDevToolPlugin)]
async fn js_chunk_hash(
  &self,
  _compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  hasher: &mut RspackHasher,
) -> Result<()> {
  RspackHash::hash(&EVAL_SOURCE_MAP_DEV_TOOL_PLUGIN_NAME, hasher);
  if self.scopes {
    RspackHash::hash(&"scopes", hasher);
  }
  Ok(())
}

#[plugin_hook(JavascriptModulesInlineInRuntimeBailout for EvalSourceMapDevToolPlugin)]
async fn inline_in_runtime_bailout(&self, _compilation: &Compilation) -> Result<Option<String>> {
  Ok(Some("the eval-source-map devtool is used.".to_string()))
}

#[plugin_hook(CompilationAdditionalModuleRuntimeRequirements for EvalSourceMapDevToolPlugin,tracing=false)]
async fn additional_module_runtime_requirements(
  &self,
  compilation: &Compilation,
  _module: &ModuleIdentifier,
  runtime_requirements: &mut RuntimeGlobals,
) -> Result<()> {
  if compilation.options.output.trusted_types.is_some() {
    runtime_requirements.insert(RuntimeGlobals::CREATE_SCRIPT);
  }

  Ok(())
}

impl Plugin for EvalSourceMapDevToolPlugin {
  fn name(&self) -> &'static str {
    EVAL_SOURCE_MAP_DEV_TOOL_PLUGIN_NAME
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    SourceMapDevToolModuleOptionsPlugin::new(SourceMapDevToolModuleOptionsPluginOptions {
      source_map_kind: ctx.merge_module_source_map_kind(self.source_map_kind),
    })
    .apply(ctx)?;

    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .additional_module_runtime_requirements
      .tap(additional_module_runtime_requirements::new(self));
    Ok(())
  }
}
