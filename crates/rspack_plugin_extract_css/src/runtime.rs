use itertools::Itertools;
use rspack_core::{
  BooleanMatcher, ChunkUkey, Compilation, RuntimeCodeTemplate, RuntimeGlobals,
  RuntimeGlobalsRenderMode, RuntimeModule, RuntimeModuleGenerateContext, RuntimeModuleStage,
  RuntimeTemplate, chunk_graph_chunk::ChunkIdSet, compile_boolean_matcher, impl_runtime_module,
  runtime_module_template,
};
use rspack_error::Result;
use rspack_plugin_runtime::{
  CreateLinkData, LinkPrefetchData, LinkPreloadData, RuntimePlugin,
  define_runtime_module_templates, get_chunk_runtime_requirements,
  render_chunk_loading_hmr_state_expression, stringify_chunks,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::plugin::{InsertType, MINI_CSS_CHUNK_FILENAME_EXPORT_GLOBAL, SOURCE_TYPE};

fn render_mini_css_chunk_filename(runtime_template: &RuntimeCodeTemplate) -> String {
  if runtime_template.render_mode() == RuntimeGlobalsRenderMode::RspackExport {
    MINI_CSS_CHUNK_FILENAME_EXPORT_GLOBAL.to_string()
  } else {
    format!("{}.miniCssF", runtime_template.render_runtime_argument())
  }
}

define_runtime_module_templates! {
  entry: "./runtime/css_loading_entry.ejs",
  fragments: {
    link_runtime: "./runtime/css_loading.ejs",
    create_link: "./runtime/css_loading_create_link.ejs",
    with_hmr: "./runtime/css_loading_with_hmr.ejs",
    with_loading: "./runtime/css_loading_with_loading.ejs",
    with_prefetch: "./runtime/css_loading_with_prefetch.ejs",
    with_prefetch_link: "./runtime/css_loading_with_prefetch_link.ejs",
    with_preload: "./runtime/css_loading_with_preload.ejs",
    with_preload_link: "./runtime/css_loading_with_preload_link.ejs",
  },
  extra_variables: [MINI_CSS_CHUNK_FILENAME_EXPORT_GLOBAL],
}

#[impl_runtime_module]
#[derive(Debug)]
pub(crate) struct CssLoadingRuntimeModule {
  attributes: FxHashMap<String, String>,
  link_type: Option<String>,
  insert: InsertType,
}

impl CssLoadingRuntimeModule {
  pub(crate) fn get_runtime_requirements(runtime_requirements: &RuntimeGlobals) -> RuntimeGlobals {
    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS);
    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let mut requirements = RuntimeGlobals::default();

    if with_loading || with_hmr {
      requirements.extend(TEMPLATES.link_runtime.requirements().dependencies);
    }

    if with_loading {
      requirements.extend(TEMPLATES.with_loading.requirements().dependencies);

      if runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS) {
        requirements.extend(
          (TEMPLATES.with_prefetch.requirements() | TEMPLATES.with_prefetch_link.requirements())
            .dependencies,
        );
      }
      if runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS) {
        requirements.extend(
          (TEMPLATES.with_preload.requirements() | TEMPLATES.with_preload_link.requirements())
            .dependencies,
        );
      }
    }

    if with_hmr {
      requirements.extend(TEMPLATES.with_hmr.requirements().dependencies);
    }

    requirements
  }

  pub(crate) fn new(
    runtime_template: &RuntimeTemplate,
    attributes: FxHashMap<String, String>,
    link_type: Option<String>,
    insert: InsertType,
  ) -> Self {
    Self::with_name(
      runtime_template,
      "css loading",
      attributes,
      link_type,
      insert,
    )
  }

  fn get_css_chunks(&self, compilation: &Compilation) -> FxHashSet<ChunkUkey> {
    let mut set: FxHashSet<ChunkUkey> = Default::default();
    let module_graph = compilation.get_module_graph();

    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .expect_get(&self.chunk().expect("should attached chunk"));

    for chunk in
      chunk.get_all_async_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
    {
      if compilation
        .build_chunk_graph_artifact
        .chunk_graph
        .has_chunk_module_by_source_type(&chunk, SOURCE_TYPE[0], module_graph)
      {
        set.insert(chunk);
      }
    }

    set
  }
}

#[async_trait::async_trait]
impl RuntimeModule for CssLoadingRuntimeModule {
  fn stage(&self) -> RuntimeModuleStage {
    RuntimeModuleStage::Attach
  }

  fn should_isolate(&self, _runtime_mode: rspack_core::runtime_mode::RuntimeMode) -> bool {
    true
  }

  fn runtime_requirements(
    &self,
    compilation: &Compilation,
  ) -> rspack_core::RuntimeModuleRuntimeRequirements {
    let Some(chunk_ukey) = self.chunk() else {
      return rspack_core::RuntimeModuleRuntimeRequirements::default();
    };
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);
    let mut dependencies = RuntimeGlobals::default();
    let mut weak = RuntimeGlobals::default();
    if runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS) {
      dependencies.insert(
        TEMPLATES.link_runtime.requirements().dependencies
          | TEMPLATES.with_loading.requirements().dependencies,
      );
      weak.insert(TEMPLATES.create_link.requirements().weak);
    }
    if runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS) {
      dependencies.insert(
        TEMPLATES.link_runtime.requirements().dependencies
          | TEMPLATES.with_hmr.requirements().dependencies,
      );
      weak.insert(TEMPLATES.create_link.requirements().weak);
    }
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
    rspack_core::RuntimeModuleRuntimeRequirements {
      dependencies,
      weak,
      ..Default::default()
    }
  }

  runtime_module_template!(templates = TEMPLATES);

  async fn generate(&self, context: &RuntimeModuleGenerateContext<'_>) -> Result<String> {
    let compilation = context.compilation;
    let runtime_template = context.runtime_template;
    let runtime_hooks = RuntimePlugin::get_compilation_hooks(compilation.id());
    let chunk_ukey = self.chunk().expect("should attached chunk");
    let chunk = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .chunks
      .expect_get(&chunk_ukey);
    let runtime_requirements = get_chunk_runtime_requirements(compilation, &chunk_ukey);

    let with_loading = runtime_requirements.contains(RuntimeGlobals::ENSURE_CHUNK_HANDLERS) && {
      chunk
        .get_all_async_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
        .iter()
        .any(|chunk| {
          compilation
            .build_chunk_graph_artifact
            .chunk_graph
            .has_chunk_module_by_source_type(chunk, SOURCE_TYPE[0], compilation.get_module_graph())
        })
    };

    let with_hmr = runtime_requirements.contains(RuntimeGlobals::HMR_DOWNLOAD_UPDATE_HANDLERS);
    let with_fetch_priority = runtime_requirements.contains(RuntimeGlobals::HAS_FETCH_PRIORITY);

    if !with_hmr && !with_loading {
      return Ok(String::new());
    }

    let condition_map = compilation
      .build_chunk_graph_artifact
      .chunk_graph
      .get_chunk_condition_map(&chunk_ukey, compilation, chunk_has_css);
    let has_css_matcher = compile_boolean_matcher(&condition_map);

    let with_prefetch = runtime_requirements.contains(RuntimeGlobals::PREFETCH_CHUNK_HANDLERS);
    let with_preload = runtime_requirements.contains(RuntimeGlobals::PRELOAD_CHUNK_HANDLERS);
    let cross_origin = compilation.options.output.cross_origin_loading.to_string();

    let mut attr = String::default();
    let mut attributes: Vec<(&String, &String)> = self.attributes.iter().collect::<Vec<_>>();
    attributes.sort_unstable_by_key(|(k1, _)| *k1);

    for (attr_key, attr_value) in attributes {
      attr += &format!("linkTag.setAttribute({attr_key}, {attr_value});\n");
    }
    let create_link_raw = runtime_template.render(
      &TEMPLATES.create_link.key(self.id().as_str()),
      Some(serde_json::json!({
        "_set_attributes": &attr,
        "_set_linktype": self.link_type.clone().unwrap_or_default(),
        "_cross_origin": &cross_origin,
        "_with_fetch_priority": with_fetch_priority,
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

    let (insert_type, insert_value) = match &self.insert {
      InsertType::Fn(function) => ("function", function.as_str()),
      InsertType::Selector(selector) => ("selector", selector.as_str()),
      InsertType::Default => ("default", ""),
    };
    let chunk_css_filename = render_mini_css_chunk_filename(runtime_template);
    let loading = with_loading
      .then(|| self.get_css_chunks(compilation))
      .filter(|chunks| !chunks.is_empty())
      .map(|chunks| {
        let css_chunks = chunks
          .iter()
          .filter_map(|id| {
            let css_chunk = compilation
              .build_chunk_graph_artifact
              .chunk_graph
              .chunks
              .expect_get(id);
            css_chunk
              .id()
              .map(|id| format!("{}: 1,\n", rspack_util::json_stringify(id)))
          })
          .sorted_unstable()
          .collect::<String>();
        serde_json::json!({
          "runtime_chunk_id": rspack_util::json_stringify(chunk.expect_id()),
          "css_chunks": css_chunks,
        })
      });

    let hmr = with_hmr.then(|| {
      let mut all_initial_chunk_ids = ChunkIdSet::default();
      for chunk_ukey in chunk
        .get_all_initial_chunks(&compilation.build_chunk_graph_artifact.chunk_group_by_ukey)
        .iter()
      {
        if let Some(id) = compilation
          .build_chunk_graph_artifact
          .chunk_graph
          .chunks
          .expect_get(chunk_ukey)
          .id()
        {
          all_initial_chunk_ids.insert(id.clone());
        }
      }
      serde_json::json!({
        "initial_chunk_ids": stringify_chunks(&all_initial_chunk_ids, 1),
        "js_state_expression": render_chunk_loading_hmr_state_expression(runtime_template, &chunk_ukey, compilation),
      })
    });

    let with_link_hints =
      with_loading && !matches!(has_css_matcher, BooleanMatcher::Condition(false));
    let link_prefetch = if with_prefetch && with_link_hints {
      let link_prefetch_raw = runtime_template.render(
        &TEMPLATES.with_prefetch_link.key(self.id().as_str()),
        Some(serde_json::json!({
          "_cross_origin": &cross_origin,
          "_get_chunk_css_filename": &chunk_css_filename,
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

    let link_preload = if with_preload && with_link_hints {
      let link_preload_raw = runtime_template.render(
        &TEMPLATES.with_preload_link.key(self.id().as_str()),
        Some(serde_json::json!({
          "_cross_origin": &cross_origin,
          "_get_chunk_css_filename": &chunk_css_filename,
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

    runtime_template.render(
      self.id().as_str(),
      Some(serde_json::json!({
        "_template_prefix": self.id().as_str(),
        "_create_link": create_link,
        "_insert_type": insert_type,
        "_insert_value": insert_value,
        "_get_chunk_css_filename": chunk_css_filename,
        "_with_loading": loading.is_some(),
        "_loading": loading,
        "_with_hmr": with_hmr,
        "_hmr": hmr,
        "_css_matcher": has_css_matcher.render("chunkId"),
        "_with_prefetch": link_prefetch.is_some(),
        "_create_prefetch_link": link_prefetch,
        "_with_preload": link_preload.is_some(),
        "_create_preload_link": link_preload,
      })),
    )
  }
}

fn chunk_has_css(chunk: &ChunkUkey, compilation: &Compilation) -> bool {
  compilation
    .build_chunk_graph_artifact
    .chunk_graph
    .has_chunk_module_by_source_type(chunk, SOURCE_TYPE[0], compilation.get_module_graph())
}
