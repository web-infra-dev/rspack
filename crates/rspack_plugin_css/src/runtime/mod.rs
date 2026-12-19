use rspack_core::{
  BooleanMatcher, ChunkGroupOrderKey, ChunkLoading, ChunkLoadingType, ChunkUkey, Compilation,
  CrossOriginLoading, RuntimeGlobals, RuntimeModule, RuntimeModuleGenerateContext,
  RuntimeModuleRuntimeRequirements, RuntimeModuleStage, RuntimeTemplate,
  chunk_graph_chunk::ChunkIdSet, compile_boolean_matcher, impl_runtime_module,
  runtime_module_template,
};
use rspack_plugin_javascript::impl_plugin_for_js_plugin::chunk_has_js;
use rspack_plugin_runtime::{
  CreateLinkData, LinkPrefetchData, LinkPreloadData, RuntimePlugin, chunk_has_css,
  define_runtime_module_templates, get_chunk_runtime_requirements, get_css_chunk_loading_chunks,
  is_enabled_for_chunk, render_chunk_loading_hmr_state_expression, stringify_chunks,
};
use rspack_util::json_stringify;
use rustc_hash::FxHashMap;

define_runtime_module_templates! {
  entry: "./css_loading_entry.ejs",
  fragments: {
    link_runtime: "./css_loading.ejs",
    create_link: "./css_loading_create_link.ejs",
    with_hmr: "./css_loading_with_hmr.ejs",
    with_loading: "./css_loading_with_loading.ejs",
    with_prefetch: "./css_loading_with_prefetch.ejs",
    with_prefetch_link: "./css_loading_with_prefetch_link.ejs",
    with_preload: "./css_loading_with_preload.ejs",
    with_preload_link: "./css_loading_with_preload_link.ejs",
    with_style: "./css_loading_with_style.ejs",
    with_style_sheet: "./css_loading_with_style_sheet.ejs",
  },
  extra_variables: ["cssInstalledChunks"],
}

#[impl_runtime_module]
#[derive(Debug)]
pub struct CssLoadingRuntimeModule {}

impl CssLoadingRuntimeModule {
  pub fn get_runtime_requirements_basic() -> RuntimeGlobals {
    TEMPLATES.link_runtime.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_loading() -> RuntimeGlobals {
    TEMPLATES.with_loading.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_hmr() -> RuntimeGlobals {
    TEMPLATES.with_hmr.requirements().dependencies
  }
  pub fn get_runtime_requirements_with_prefetch() -> RuntimeGlobals {
    (TEMPLATES.with_prefetch.requirements() | TEMPLATES.with_prefetch_link.requirements())
      .dependencies
  }
  pub fn get_runtime_requirements_with_preload() -> RuntimeGlobals {
    (TEMPLATES.with_preload.requirements() | TEMPLATES.with_preload_link.requirements())
      .dependencies
  }
  pub fn get_runtime_requirements_with_style() -> RuntimeModuleRuntimeRequirements {
    RuntimeModuleRuntimeRequirements {
      define: RuntimeGlobals::CSS_INJECT_STYLE,
      ..TEMPLATES.with_style.requirements()
    }
  }
  pub fn get_runtime_requirements_with_style_sheet() -> RuntimeModuleRuntimeRequirements {
    TEMPLATES.with_style_sheet.requirements()
  }
}

impl CssLoadingRuntimeModule {
  pub fn new(runtime_template: &RuntimeTemplate) -> Self {
    Self::with_default(runtime_template)
  }

  /// The stylesheet link runtime belongs to the chunk loading runtimes that can
  /// load a `<link>`: jsonp and import. Other chunk loading runtimes still need
  /// the style-sheet/inject runtimes but cannot use link loading.
  pub(crate) fn link_runtime_enabled(compilation: &Compilation, chunk_ukey: &ChunkUkey) -> bool {
    is_enabled_for_chunk(
      chunk_ukey,
      &ChunkLoading::Enable(ChunkLoadingType::Jsonp),
      compilation,
    ) || is_enabled_for_chunk(
      chunk_ukey,
      &ChunkLoading::Enable(ChunkLoadingType::Import),
      compilation,
    )
  }

  pub(crate) fn chunk_has_async_css(
    compilation: &Compilation,
    chunk_ukey: &ChunkUkey,
    runtime_requirements: &RuntimeGlobals,
  ) -> bool {
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_by_ukey
      .expect_get(chunk_ukey);
    let include_entries =
      runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_INCLUDE_ENTRIES);
    get_css_chunk_loading_chunks(chunk, compilation, include_entries)
      .iter()
      .any(|c| chunk_has_css(c, compilation))
  }
}

#[async_trait::async_trait]
impl RuntimeModule for CssLoadingRuntimeModule {
  fn runtime_requirements(
    &self,
    compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return rspack_core::RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let link_runtime_enabled = Self::link_runtime_enabled(compilation, &chunk_ukey);
    let mut dependencies = RuntimeGlobals::default();
    let mut weak = RuntimeGlobals::default();
    if link_runtime_enabled {
      let has_async_css = runtime_requirements
        .contains(RuntimeGlobals::HAS_CSS_MODULES | RuntimeGlobals::ENSURE_CHUNK_HANDLERS)
        && Self::chunk_has_async_css(compilation, &chunk_ukey, runtime_requirements);
      if has_async_css {
        dependencies.insert(
          Self::get_runtime_requirements_basic() | Self::get_runtime_requirements_with_loading(),
        );
        weak.insert(TEMPLATES.create_link.requirements().weak);
        if runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
          let requirements =
            TEMPLATES.with_prefetch.requirements() | TEMPLATES.with_prefetch_link.requirements();
          dependencies.insert(requirements.dependencies);
          weak.insert(requirements.weak);
        }
        if runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
          let requirements =
            TEMPLATES.with_preload.requirements() | TEMPLATES.with_preload_link.requirements();
          dependencies.insert(requirements.dependencies);
          weak.insert(requirements.weak);
        }
      }
      if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
        dependencies.insert(
          Self::get_runtime_requirements_basic() | Self::get_runtime_requirements_with_hmr(),
        );
        weak.insert(TEMPLATES.create_link.requirements().weak);
      }
    }
    let mut define = RuntimeGlobals::default();
    if runtime_requirements.contains(RuntimeGlobals::CSS_INJECT_STYLE) {
      let requirements = Self::get_runtime_requirements_with_style();
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
      define.insert(requirements.define);
    }
    if runtime_requirements.contains(RuntimeGlobals::CSS_STYLE_SHEET) {
      let requirements = Self::get_runtime_requirements_with_style_sheet();
      dependencies.insert(requirements.dependencies);
      weak.insert(requirements.weak);
      define.insert(requirements.define);
    }
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies,
      weak,
      define,
      ..Default::default()
    }
  }

  runtime_module_template!(templates = TEMPLATES);

  async fn generate(
    &self,
    context: &RuntimeModuleGenerateContext<'_>,
  ) -> rspack_error::Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    if let Some(chunk_ukey) = self.chunk() {
      let chunk = compilation
        .build_chunk_graph_artifact
        .chunk_by_ukey
        .expect_get(&chunk_ukey);
      let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);

      let unique_name = &compilation.options.output.unique_name;
      let with_css_modules = runtime_requirements.contains(RuntimeGlobals::HAS_CSS_MODULES);
      let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
      let with_inject_style = runtime_requirements.contains(RuntimeGlobals::CSS_INJECT_STYLE);
      let with_style_sheet = runtime_requirements.contains(RuntimeGlobals::CSS_STYLE_SHEET);

      let include_entries =
        runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_INCLUDE_ENTRIES);
      let css_loading_chunks = get_css_chunk_loading_chunks(chunk, compilation, include_entries);
      let condition_map: FxHashMap<String, bool> = css_loading_chunks
        .iter()
        .map(|c| {
          let loading_chunk = compilation
            .build_chunk_graph_artifact
            .chunk_by_ukey
            .expect_get(c);
          (
            loading_chunk.expect_id().to_string(),
            chunk_has_css(c, compilation),
          )
        })
        .collect();
      let has_css_matcher = compile_boolean_matcher(&condition_map);
      let has_css = !matches!(has_css_matcher, BooleanMatcher::Condition(false));

      let with_loading = with_css_modules
        && runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS)
        && has_css;
      let with_fetch_priority = runtime_requirements.contains(RuntimeGlobals::HAS_FETCH_PRIORITY);

      let initial_chunks =
        chunk.get_all_initial_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey);
      // The JS chunk-loading state pre-marks these as loaded whether or not this
      // page includes them, so only an existing <link> proves they are present.
      let mut css_only_initial_chunk_ids = ChunkIdSet::default();

      for initial_chunk_ukey in initial_chunks.iter() {
        if *initial_chunk_ukey == chunk_ukey || chunk_has_js(initial_chunk_ukey, compilation) {
          continue;
        }
        let id = compilation
          .build_chunk_graph_artifact
          .chunk_by_ukey
          .expect_get(initial_chunk_ukey)
          .expect_id()
          .clone();
        css_only_initial_chunk_ids.insert(id);
      }

      let environment = &compilation.options.output.environment;
      let is_neutral_platform = compilation.platform.is_neutral();
      let with_prefetch = with_loading
        && runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS)
        && (environment.supports_document() || is_neutral_platform)
        && chunk.has_child_by_order(
          compilation,
          &ChunkGroupOrderKey::Prefetch,
          true,
          &|c, comp| css_loading_chunks.contains(c) && chunk_has_css(c, comp),
        );
      let with_preload = with_loading
        && runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS)
        && (environment.supports_document() || is_neutral_platform)
        && chunk.has_child_by_order(
          compilation,
          &ChunkGroupOrderKey::Preload,
          true,
          &|c, comp| css_loading_chunks.contains(c) && chunk_has_css(c, comp),
        );

      // Link loading only works with the chunk loading runtimes that emit
      // stylesheet links: jsonp and import. Style-sheet/inject runtimes still
      // render for other chunk loading runtimes.
      let with_link_runtime = Self::link_runtime_enabled(compilation, &chunk_ukey)
        && (with_hmr || with_loading || with_prefetch || with_preload);

      if !with_link_runtime && !with_inject_style && !with_style_sheet {
        return Ok(String::new());
      }

      let (create_link, link_prefetch, link_preload) = if with_link_runtime {
        let runtime_hooks = RuntimePlugin::get_compilation_hooks(compilation.id());
        let create_link_raw = runtime_template.render(
          &TEMPLATES.create_link.key(self.id().as_str()),
          Some(serde_json::json!({
            "_with_hmr": with_hmr,
            "_with_fetch_priority": with_fetch_priority,
            "_cross_origin": match &compilation.options.output.cross_origin_loading {
              CrossOriginLoading::Disable => String::new(),
              CrossOriginLoading::Enable(cross_origin) => cross_origin.clone(),
            },
            "_unique_name": unique_name,
          })),
        )?;

        let create_link = runtime_hooks
          .borrow()
          .create_link
          .call(
            compilation,
            CreateLinkData {
              code: create_link_raw,
              chunk,
            },
          )
          .await?
          .code;

        let cross_origin = compilation.options.output.cross_origin_loading.to_string();
        let link_prefetch = if with_prefetch && has_css {
          let link_prefetch_raw = runtime_template.render(
            &TEMPLATES.with_prefetch_link.key(self.id().as_str()),
            Some(serde_json::json!({
              "_cross_origin": &cross_origin,
            })),
          )?;

          Some(
            runtime_hooks
              .borrow()
              .link_prefetch
              .call(
                compilation,
                LinkPrefetchData {
                  code: link_prefetch_raw,
                  chunk,
                },
              )
              .await?
              .code,
          )
        } else {
          None
        };

        let link_preload = if with_preload && has_css {
          let link_preload_raw = runtime_template.render(
            &TEMPLATES.with_preload_link.key(self.id().as_str()),
            Some(serde_json::json!({
              "_cross_origin": &cross_origin,
            })),
          )?;

          Some(
            runtime_hooks
              .borrow()
              .link_preload
              .call(
                compilation,
                LinkPreloadData {
                  code: link_preload_raw,
                  chunk,
                },
              )
              .await?
              .code,
          )
        } else {
          None
        };

        (Some(create_link), link_prefetch, link_preload)
      } else {
        (None, None, None)
      };

      let hmr = (with_link_runtime && with_hmr).then(|| {
        serde_json::json!({
          "css_only_initial_chunk_ids": stringify_chunks(&css_only_initial_chunk_ids, 1),
          "js_state_expression": render_chunk_loading_hmr_state_expression(runtime_template, &chunk_ukey, compilation),
        })
      });
      let data_rspack_prefix = with_inject_style.then(|| {
        if unique_name.is_empty() {
          json_stringify("rspack:")
        } else {
          json_stringify(&format!("{unique_name}:"))
        }
      });
      let script_nonce = (with_inject_style
        && runtime_requirements.contains(RuntimeGlobals::SCRIPT_NONCE))
      .then(|| runtime_template.render_runtime_globals(&RuntimeGlobals::SCRIPT_NONCE));

      runtime_template.render(
        self.id().as_str(),
        Some(serde_json::json!({
          "_template_prefix": self.id().as_str(),
          "_with_link_runtime": with_link_runtime,
          "_unique_name": unique_name,
          "_create_link": create_link,
          "_chunk_load_timeout": compilation.options.output.chunk_load_timeout.to_string(),
          "_with_loading": with_loading,
          "_css_matcher": has_css_matcher.render("chunkId"),
          "_is_neutral_platform": is_neutral_platform,
          "_with_prefetch": link_prefetch.is_some(),
          "_create_prefetch_link": link_prefetch,
          "_with_preload": link_preload.is_some(),
          "_create_preload_link": link_preload,
          "_with_hmr": with_hmr,
          "_hmr": hmr,
          "_with_inject_style": with_inject_style,
          "_data_rspack_prefix": data_rspack_prefix,
          "_with_script_nonce": script_nonce.is_some(),
          "_script_nonce": script_nonce,
          "_with_style_sheet": with_style_sheet,
        })),
      )
    } else {
      unreachable!("should attach chunk for css_loading")
    }
  }

  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }
}

pub mod css_loading {
  pub use super::CssLoadingRuntimeModule;
}
