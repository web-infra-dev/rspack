use std::{fmt::Write, sync::LazyLock};

use rayon::prelude::*;
use rspack_collections::IdentifierLinkedMap;
use rspack_core::{
  Chunk, ChunkGraph, ChunkGroupUkey, ChunkInitFragments, ChunkKind, ChunkUkey,
  CodeGenerationDataChunkInitFragments, CodeGenerationDataPreservedAssetImport,
  CodeGenerationPublicPathAutoReplace, Compilation, ExternalModuleInitFragment, InitFragmentExt,
  InitFragmentStage, Module, RuntimeCodeTemplate, RuntimeGlobals, RuntimeGlobalsRenderMode,
  RuntimeModuleGenerateContext, RuntimeModuleRuntimeRequirements, SourceType,
  chunk_graph_chunk::ChunkIdSet,
  get_undo_path, render_runtime_module_source,
  rspack_sources::{
    BoxSource, ConcatSource, OriginalSource, RawStringSource, ReplaceSource, Source, SourceExt,
  },
  runtime_mode::RuntimeMode,
};
use rspack_error::{Result, ToStringResultToRspackResultExt};
use rspack_util::{concat_string, identifier::make_paths_relative, placeholder::PlaceholderFinder};

pub use crate::runtime_context::{
  render_hot_update_chunk_runtime_modules as render_rspack_hot_update_chunk_runtime_modules,
  render_rspack_runtime_modules,
  render_runtime_chunk_runtime_modules as render_rspack_runtime_chunk_runtime_modules,
  render_runtime_context_declaration, render_runtime_context_require_assignment,
  should_export_rspack_runtime_globals,
};
use crate::{JavascriptModulesPluginHooks, RenderSource};

pub fn startup_awaits_entries(compilation: &Compilation, chunk_ukey: &ChunkUkey) -> bool {
  let output = &compilation.options.output;
  if !output.module || output.iife || !output.environment.supports_top_level_await() {
    return false;
  }
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  if !chunk.has_entry_module(&compilation.build_chunk_graph_artifact.chunk_graph) {
    return false;
  }
  if !chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey) {
    return output.chunk_format == "module";
  }
  let runtime_requirements = compilation
    .cgc_runtime_requirements_artifact
    .get(chunk_ukey)
    .copied()
    .unwrap_or_default();
  !runtime_requirements.intersects(RuntimeGlobals::STARTUP | RuntimeGlobals::STARTUP_NO_DEFAULT)
}

pub fn render_awaited_entries(targets: &[String]) -> Option<String> {
  match targets {
    [] => None,
    [target] => Some(format!("{target} = await {target};")),
    targets => {
      let list = targets.join(", ");
      Some(format!("[{list}] = await Promise.all([{list}]);"))
    }
  }
}

pub const AUTO_PUBLIC_PATH_PLACEHOLDER: &str = "__RSPACK_PLUGIN_ASSET_AUTO_PUBLIC_PATH__";
pub static AUTO_PUBLIC_PATH_MATCHER: LazyLock<PlaceholderFinder> =
  LazyLock::new(|| PlaceholderFinder::new(AUTO_PUBLIC_PATH_PLACEHOLDER));

pub fn get_hmr_chunk_version<'a>(compilation: &'a Compilation, chunk: &Chunk) -> Option<&'a str> {
  if !compilation.hot
    || matches!(chunk.kind(), ChunkKind::HotUpdate)
    || compilation
      .build_chunk_graph_artifact
      .is_runtime_chunk(chunk)
    || !ChunkGraph::get_chunk_runtime_requirements(compilation, &chunk.ukey())
      .contains(RuntimeGlobals::HMR_CHUNK_VERSIONS)
  {
    return None;
  }
  chunk.rendered_content_hash_by_source_type(
    &compilation.chunk_hashes_artifact,
    &SourceType::JavaScript,
    compilation.options.output.hash_digest_length,
  )
}

#[allow(clippy::too_many_arguments)]
pub async fn render_chunk_modules(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  ordered_modules: &[&dyn Module],
  inlined_modules: Option<&IdentifierLinkedMap<ChunkGroupUkey>>,
  all_strict: bool,
  output_path: &str,
  hooks: &JavascriptModulesPluginHooks,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<Option<(BoxSource, ChunkInitFragments)>> {
  let module_runtime_scope = compilation
    .runtime_template
    .create_module_code_template()
    .render_runtime_scope();
  let module_sources = rspack_parallel::scope::<_, _>(|token| {
    for &module in ordered_modules {
      if inlined_modules.is_some_and(|entries| entries.contains_key(&module.identifier())) {
        continue;
      }

      let s = unsafe {
        token.used((
          compilation,
          chunk_ukey,
          module,
          all_strict,
          output_path,
          hooks,
          runtime_template,
          module_runtime_scope.as_ref(),
        ))
      };
      s.spawn(
        |(
          compilation,
          chunk_ukey,
          module,
          all_strict,
          output_path,
          hooks,
          runtime_template,
          module_runtime_scope,
        )| async move {
          render_module_parts(
            compilation,
            chunk_ukey,
            module,
            all_strict,
            true,
            true,
            output_path,
            hooks,
            runtime_template,
            Some(module_runtime_scope),
          )
          .await
          .map(|result| result.map(|(source, fragments)| (module.identifier(), source, fragments)))
        },
      );
    }
  })
  .await
  .into_iter()
  .map(|r| r.to_rspack_result())
  .collect::<Result<Vec<_>>>()?;

  let mut module_code_array = Vec::with_capacity(module_sources.len());
  for item in module_sources {
    if let Some(i) = item? {
      module_code_array.push(i);
    }
  }

  if module_code_array.is_empty() {
    return Ok(None);
  }

  module_code_array.sort_by_cached_key(|(module_identifier, _, _)| {
    make_paths_relative(&compilation.options.context, module_identifier.as_str())
  });

  let mut chunk_init_fragments = ChunkInitFragments::default();
  let mut builder = ModuleFactoriesBuilder::new();
  for (_, module, fragments) in module_code_array {
    chunk_init_fragments.extend(fragments);
    builder.add(module);
  }

  Ok(Some((builder.finish(), chunk_init_fragments)))
}

// Factory wrappers can stay as text until the module order is known. Hooks
// that inspect or replace a wrapper still receive a complete source.
enum RenderedModule {
  Factory {
    prefix: String,
    body: BoxSource,
    suffix: &'static str,
  },
  Source(BoxSource),
}

impl RenderedModule {
  fn into_source(self) -> BoxSource {
    match self {
      Self::Source(source) => source,
      Self::Factory {
        prefix,
        body,
        suffix,
      } => {
        let mut source = ConcatSource::default();
        source.add(RawStringSource::from(prefix));
        source.add(body);
        source.add(RawStringSource::from_static(suffix));
        source.boxed()
      }
    }
  }
}

struct ModuleFactoriesBuilder {
  sources: ConcatSource,
  pending: &'static str,
  wrapped: Vec<BoxSource>,
}

impl ModuleFactoriesBuilder {
  fn new() -> Self {
    Self {
      sources: ConcatSource::default(),
      pending: "{\n",
      wrapped: Vec::new(),
    }
  }

  fn add(&mut self, module: RenderedModule) {
    match module {
      RenderedModule::Factory {
        prefix,
        body,
        suffix,
      } => {
        self.flush_wrapped();
        // Merge the previous closing delimiter and this prefix before boxing.
        self
          .sources
          .add(RawStringSource::from(concat_string!(self.pending, prefix)));
        self.sources.add(body);
        self.pending = suffix;
      }
      RenderedModule::Source(source) => {
        if !self.pending.is_empty() {
          self.sources.add(RawStringSource::from_static(self.pending));
          self.pending = "";
        }
        self.wrapped.push(source);
      }
    }
  }

  fn flush_wrapped(&mut self) {
    if self.wrapped.is_empty() {
      return;
    }
    // Plugin wrappers are already sources. Flatten them in parallel, keeping
    // the sorted order and avoiding a temporary ConcatSource per small job.
    let batches = std::mem::take(&mut self.wrapped)
      .into_par_iter()
      .with_min_len(32)
      .fold(ConcatSource::default, |mut batch, source| {
        batch.add(source);
        batch
      })
      .collect::<Vec<_>>();
    for batch in batches {
      self.sources.add(batch);
    }
  }

  fn finish(mut self) -> BoxSource {
    self.flush_wrapped();
    if self.pending.is_empty() {
      self.sources.add(RawStringSource::from_static("\n}"));
    } else {
      self
        .sources
        .add(RawStringSource::from(concat_string!(self.pending, "\n}")));
    }
    self.sources.boxed()
  }
}

#[allow(clippy::too_many_arguments)]
pub async fn render_module(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  module: &dyn Module,
  all_strict: bool,
  factory: bool,
  render_preserved_asset_import_fragment: bool,
  output_path: &str,
  hooks: &JavascriptModulesPluginHooks,
  runtime_template: &RuntimeCodeTemplate,
  module_runtime_scope: Option<&str>,
) -> Result<Option<(BoxSource, ChunkInitFragments)>> {
  let Some((module, fragments)) = render_module_parts(
    compilation,
    chunk_ukey,
    module,
    all_strict,
    factory,
    render_preserved_asset_import_fragment,
    output_path,
    hooks,
    runtime_template,
    module_runtime_scope,
  )
  .await?
  else {
    return Ok(None);
  };
  Ok(Some((module.into_source(), fragments)))
}

#[allow(clippy::too_many_arguments)]
async fn render_module_parts(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  module: &dyn Module,
  all_strict: bool,
  factory: bool,
  render_preserved_asset_import_fragment: bool,
  output_path: &str,
  hooks: &JavascriptModulesPluginHooks,
  runtime_template: &RuntimeCodeTemplate,
  module_runtime_scope: Option<&str>,
) -> Result<Option<(RenderedModule, ChunkInitFragments)>> {
  let module_identifier = module.identifier();
  let chunk = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey);
  let code_gen_result = compilation
    .code_generation_results
    .get(&module_identifier, Some(chunk.runtime()));
  let Some(origin_source) = code_gen_result.get(&SourceType::JavaScript) else {
    return Ok(None);
  };

  let mut module_chunk_init_fragments = code_gen_result
    .data()
    .get::<CodeGenerationDataChunkInitFragments>()
    .map_or_default(|fragments| fragments.inner().clone());
  if render_preserved_asset_import_fragment
    && let Some(asset_import) = code_gen_result
      .data()
      .get::<CodeGenerationDataPreservedAssetImport>()
  {
    // The normal JavaScript renderer has no chunk linker for raw imports. Use the same structured
    // fragment as ExternalModuleDependency, after the final output-relative request is known.
    let relative = get_undo_path(
      output_path,
      compilation.options.output.path.to_string(),
      true,
    );
    let request = AUTO_PUBLIC_PATH_MATCHER
      .replace(asset_import.request(), &relative)
      .into_owned();
    let position = compilation
      .get_module_graph()
      .get_pre_order_index(&module_identifier)
      .map_or(0, |index| index as i32);
    module_chunk_init_fragments.push(
      ExternalModuleInitFragment::new(
        request,
        Vec::new(),
        Some(asset_import.binding().to_string()),
        InitFragmentStage::StageESMImports,
        position,
      )
      .boxed(),
    );
  }
  let mut render_runtime_requirements = *code_gen_result.runtime_requirements();

  let mut render_source = if code_gen_result
    .data()
    .get::<CodeGenerationPublicPathAutoReplace>()
    .is_some()
  {
    let content = origin_source.source().into_string_lossy();
    let auto_public_path_matches: Vec<_> = AUTO_PUBLIC_PATH_MATCHER.find_iter(&content).collect();
    if !auto_public_path_matches.is_empty() {
      let mut replace = ReplaceSource::new(origin_source.clone());
      let relative = get_undo_path(
        output_path,
        compilation.options.output.path.to_string(),
        true,
      );
      for range in auto_public_path_matches {
        replace.replace(range.start as u32, range.end as u32, relative.clone(), None);
      }
      RenderSource {
        source: replace.boxed(),
      }
    } else {
      RenderSource {
        source: origin_source.clone(),
      }
    }
  } else {
    RenderSource {
      source: origin_source.clone(),
    }
  };

  /*
  If supports method shorthand, render function factory as:
  "./module.js"(module) { code }
  Otherwise render as:
  "./module.js": (function(module) { code })
  */
  let use_method_shorthand = compilation
    .options
    .output
    .environment
    .supports_method_shorthand();

  hooks
    .render_module_content
    .call(
      compilation,
      chunk_ukey,
      module,
      &mut render_source,
      &mut render_runtime_requirements,
      &mut module_chunk_init_fragments,
      runtime_template,
    )
    .await?;

  let sources = if factory {
    let module_id = ChunkGraph::get_module_id(&compilation.module_ids_artifact, module_identifier)
      .expect("should have module_id in render_module")
      .to_json();

    let mut post_module_container = {
      let runtime_requirements = ChunkGraph::get_module_runtime_requirements(
        compilation,
        module_identifier,
        chunk.runtime(),
      );

      let need_module = runtime_requirements.is_some_and(|r| r.contains(RuntimeGlobals::MODULE));
      let need_exports = runtime_requirements.is_some_and(|r| r.contains(RuntimeGlobals::EXPORTS));
      // The ESM bootstrap already passes the loader selected by factory interceptors.
      // Bind it locally so callbacks keep their module's loader after execution returns.
      let need_require = if runtime_template.render_mode() == RuntimeGlobalsRenderMode::RspackExport
      {
        render_runtime_requirements
          .intersects(RuntimeGlobals::REQUIRE | RuntimeGlobals::REQUIRE_SCOPE)
          && compilation
            .runtime_proxy_metadata_artifact
            .get(chunk_ukey)
            .is_some_and(|m| m.runtime_module_bridge.intercepted_factories)
      } else {
        render_runtime_requirements
          .intersects(RuntimeGlobals::REQUIRE | RuntimeGlobals::REQUIRE_SCOPE)
          || !render_runtime_requirements
            .renderable_require_scope()
            .is_empty()
      };
      let (module_prefix, module_argument) = if need_module || need_exports || need_require {
        let prefix = if need_module { "" } else { "__unused_rspack_" };
        (
          prefix,
          runtime_template.render_module_argument(module.get_module_argument()),
        )
      } else {
        ("", "")
      };
      let (exports_prefix, exports_argument) = if need_exports || need_require {
        let prefix = if need_exports {
          ", "
        } else {
          ", __unused_rspack_"
        };
        (
          prefix,
          runtime_template.render_exports_argument(module.get_exports_argument()),
        )
      } else {
        ("", "")
      };
      let (require_prefix, require_argument) = if need_require {
        (
          ", ",
          module_runtime_scope
            .expect("module runtime scope should be provided for factory modules"),
        )
      } else {
        ("", "")
      };

      let direct =
        hooks.render_module_container.is_empty() && hooks.render_module_package.is_empty();
      let opening = if use_method_shorthand {
        "("
      } else {
        ": (function ("
      };
      let suffix = if use_method_shorthand {
        "\n\n},\n"
      } else {
        "\n\n}),\n"
      };
      let strict = if module.build_info().strict && !all_strict {
        "\"use strict\";\n"
      } else {
        ""
      };
      let mut container_prefix = concat_string!(
        if direct { module_id.as_str() } else { "" },
        opening,
        module_prefix,
        module_argument,
        exports_prefix,
        exports_argument,
        require_prefix,
        require_argument,
        ") {\n",
        strict,
      );
      if need_require
        && runtime_template.render_mode() == RuntimeGlobalsRenderMode::RspackContext
        && compilation
          .runtime_proxy_metadata_artifact
          .get(chunk_ukey)
          .is_some_and(|m| m.runtime_module_bridge.intercepted_factories)
      {
        let scope = module_runtime_scope.expect("module factory scope");
        let namespace = RuntimeGlobals::MAKE_NAMESPACE_OBJECT;
        let webpack_namespace = namespace.property_name().expect("webpack namespace helper");
        let rspack_namespace = namespace
          .rspack_context_property_name()
          .expect("Rspack namespace helper");
        // A webpack interceptor can call the original factory with a replacement loader.
        write!(container_prefix,
          r#"if (typeof {scope} === "function") {scope} = (function(require) {{
  var context = Object.create(require, {{
    r: {{ configurable: true, value: require }},
    {rspack_namespace}: {{ configurable: true, get: function() {{ return require.{webpack_namespace}; }}, set: function(value) {{ require.{webpack_namespace} = value; }} }}
  }});
  return typeof Proxy === "function" ? new Proxy(context, {{
    set: function(target, key, value) {{
      return Reflect.set(Object.prototype.hasOwnProperty.call(target, key) ? target : require, key, value);
    }}
  }}) : context;
}})({scope});
"#
        ).expect("writing to a String cannot fail");
      }
      let container = RenderedModule::Factory {
        prefix: container_prefix,
        body: render_source.source,
        suffix,
      };
      if direct {
        return Ok(Some((container, module_chunk_init_fragments)));
      }
      RenderSource {
        source: container.into_source(),
      }
    };

    hooks
      .render_module_container
      .call(
        compilation,
        chunk_ukey,
        module,
        &mut post_module_container,
        &mut module_chunk_init_fragments,
        runtime_template,
      )
      .await?;

    let mut post_module_package = post_module_container;

    hooks
      .render_module_package
      .call(
        compilation,
        chunk_ukey,
        module,
        &mut post_module_package,
        &mut module_chunk_init_fragments,
        runtime_template,
      )
      .await?;

    let mut sources = ConcatSource::default();
    sources.add(RawStringSource::from(module_id));
    sources.add(post_module_package.source);
    sources.boxed()
  } else {
    hooks
      .render_module_package
      .call(
        compilation,
        chunk_ukey,
        module,
        &mut render_source,
        &mut module_chunk_init_fragments,
        runtime_template,
      )
      .await?;

    render_source.source
  };

  Ok(Some((
    RenderedModule::Source(sources),
    module_chunk_init_fragments,
  )))
}

pub async fn render_chunk_runtime_modules(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<BoxSource> {
  let runtime_modules_sources =
    if compilation.options.experiments.runtime_mode == RuntimeMode::Rspack {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(chunk_ukey);
      if matches!(chunk.kind(), ChunkKind::HotUpdate) {
        crate::runtime_context::render_hot_update_chunk_runtime_modules(
          compilation,
          chunk_ukey,
          runtime_template,
        )
        .await
      } else if chunk.has_runtime(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey) {
        crate::runtime_context::render_runtime_chunk_runtime_modules(
          compilation,
          chunk_ukey,
          runtime_template,
        )
        .await
      } else {
        crate::runtime_context::render_chunk_runtime_modules(
          compilation,
          chunk_ukey,
          runtime_template,
        )
        .await
      }
    } else {
      render_runtime_modules(compilation, chunk_ukey, runtime_template).await
    }?;
  if runtime_modules_sources.source().is_empty() {
    return Ok(runtime_modules_sources);
  }

  let mut sources = ConcatSource::default();
  sources.add(RawStringSource::from(concat_string!(
    "function(",
    runtime_template.render_runtime_argument(),
    ") {\n"
  )));
  sources.add(runtime_modules_sources);
  sources.add(RawStringSource::from_static("\n}\n"));
  Ok(sources.boxed())
}

pub async fn render_runtime_modules(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
  runtime_template: &RuntimeCodeTemplate,
) -> Result<BoxSource> {
  if compilation.options.experiments.runtime_mode == RuntimeMode::Rspack {
    render_rspack_runtime_modules(compilation, chunk_ukey, runtime_template).await
  } else {
    render_webpack_runtime_modules(compilation, chunk_ukey).await
  }
}

pub(crate) struct RuntimeModuleSourceItem {
  pub source: BoxSource,
  pub requirements: RuntimeModuleRuntimeRequirements,
  pub needs_top_level: bool,
}

impl RuntimeModuleSourceItem {
  fn empty() -> Self {
    Self {
      source: ConcatSource::default().boxed(),
      requirements: Default::default(),
      needs_top_level: false,
    }
  }
}

pub(crate) async fn render_runtime_module_sources(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
) -> Result<Vec<RuntimeModuleSourceItem>> {
  let runtime_mode = compilation.options.experiments.runtime_mode;
  let is_hot_update = compilation
    .build_chunk_graph_artifact
    .chunk_by_ukey
    .expect_get(chunk_ukey)
    .kind()
    == ChunkKind::HotUpdate;
  let runtime_module_sources = rspack_parallel::scope::<_, Result<_>>(|token| {
    compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_runtime_modules_in_order(chunk_ukey, compilation)
      .map(|(identifier, runtime_module)| {
        (
          compilation
            .runtime_modules_code_generation_source
            .get(identifier)
            .expect("should have runtime module result"),
          runtime_module,
          if is_hot_update {
            compilation
              .records
              .as_ref()
              .and_then(|records| records.runtime_modules.get(identifier))
              .filter(|record| !record.has_custom_source)
              .and_then(|record| record.update_data.as_deref())
          } else {
            None
          },
        )
      })
      .for_each(|(source, module, previous)| {
        let s = unsafe { token.used((compilation, source, module, previous)) };
        s.spawn(move |(compilation, source, module, previous)| async move {
          if source.size() == 0 && previous.is_none() {
            return Ok(RuntimeModuleSourceItem::empty());
          }
          let runtime_requirements = module.runtime_requirements(compilation);
          let supports_arrow_function = compilation
            .options
            .output
            .environment
            .supports_arrow_function();
          let source = if let Some(custom_source) = module.get_custom_source() {
            RawStringSource::from(custom_source).boxed()
          } else if previous.is_some() || module.full_hash() || module.dependent_hash() {
            let runtime_template = compilation
              .runtime_template
              .create_runtime_module_code_template();
            let context = RuntimeModuleGenerateContext {
              compilation,
              runtime_template: &runtime_template,
            };
            let update = if let Some(previous) = previous {
              module.generate_update(&context, previous).await?
            } else {
              None
            };
            let generated = match update {
              Some(source) => Some(source),
              None if module.full_hash() || module.dependent_hash() => {
                Some(module.generate(&context).await?)
              }
              None => None,
            };
            if let Some(generated) = generated {
              if module.get_source_map_kind().enabled() {
                OriginalSource::new(generated, module.identifier().as_str()).boxed()
              } else {
                RawStringSource::from(generated).boxed()
              }
            } else {
              source.clone()
            }
          } else {
            source.clone()
          };
          if source.size() == 0 {
            return Ok(RuntimeModuleSourceItem::empty());
          }
          let should_isolate = module.should_isolate(runtime_mode);
          let needs_top_level = matches!(runtime_mode, RuntimeMode::Rspack)
            && module.get_constructor_name() == "ExportRequireRuntimeModule";
          let sources = render_runtime_module_source(
            module.identifier(),
            source,
            should_isolate,
            supports_arrow_function,
            matches!(runtime_mode, RuntimeMode::Rspack) && !should_isolate,
          );
          Ok(RuntimeModuleSourceItem {
            source: sources,
            requirements: runtime_requirements,
            needs_top_level,
          })
        });
      })
  })
  .await
  .into_iter()
  .map(|r| r.to_rspack_result().and_then(|result| result))
  .collect::<Result<Vec<_>>>()?;

  Ok(runtime_module_sources)
}

async fn render_webpack_runtime_modules(
  compilation: &Compilation,
  chunk_ukey: &ChunkUkey,
) -> Result<BoxSource> {
  let runtime_module_sources = render_runtime_module_sources(compilation, chunk_ukey).await?;
  let mut sources = ConcatSource::default();

  for item in runtime_module_sources {
    sources.add(item.source);
  }

  Ok(sources.boxed())
}

pub fn stringify_chunks_to_array(chunks: &ChunkIdSet) -> String {
  let mut v = chunks.iter().collect::<Vec<_>>();
  v.sort_unstable();
  rspack_util::json_stringify(&v)
}

pub fn stringify_array(vec: &[String]) -> String {
  format!(
    r#"[{}]"#,
    vec
      .iter()
      .map(|item| format!("\"{item}\""))
      .collect::<Vec<_>>()
      .join(", ")
  )
}

#[cfg(test)]
mod tests {
  use rspack_core::chunk_graph_chunk::ChunkIdSet;

  use super::stringify_chunks_to_array;

  #[test]
  fn stringify_chunks_to_array_uses_chunk_id_serialize() {
    let chunks = ChunkIdSet::from_iter([
      rspack_core::chunk_graph_chunk::ChunkId::from("681"),
      rspack_core::chunk_graph_chunk::ChunkId::from("main"),
    ]);

    assert_eq!(stringify_chunks_to_array(&chunks), "[681,\"main\"]");
  }
}
