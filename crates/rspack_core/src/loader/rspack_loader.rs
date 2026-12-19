use std::{borrow::Cow, sync::Arc};

use rspack_error::{Diagnostic, Result};
use rspack_fs::ReadableFileSystem;
use rspack_loader_runner::{
  Content, LoaderContext, LoaderDependencies, LoaderRunnerPlugin, ResourceData,
};
use rspack_paths::InternedPath;
use rspack_sources::SourceMap;

use crate::{
  BuildContext, RunnerContext,
  loader::loader_cache::{LoaderCacheAction, after_normal_chain, before_normal_chain},
  utils::{SourceMapExtraction, extract_source_map_cow},
};

pub struct RspackLoaderRunnerPlugin {
  pub build_context: Arc<BuildContext>,
  pub extract_source_map: Option<bool>,
}

impl RspackLoaderRunnerPlugin {
  fn plugin_driver(&self) -> &crate::SharedPluginDriver {
    self.build_context.plugin_driver()
  }
}

#[async_trait::async_trait]
impl LoaderRunnerPlugin for RspackLoaderRunnerPlugin {
  type Context = RunnerContext;

  fn name(&self) -> &'static str {
    "rspack-loader-runner"
  }

  async fn before_all(&self, context: &mut LoaderContext<Self::Context>) -> Result<()> {
    self
      .plugin_driver()
      .normal_module_hooks
      .loader
      .call(context)
      .await
  }

  async fn process_resource(
    &self,
    resource_data: &ResourceData,
    diagnostics: &mut Vec<Diagnostic>,
    dependencies: &mut LoaderDependencies,
    fs: Arc<dyn ReadableFileSystem>,
  ) -> Result<Option<(Content, Option<SourceMap>)>> {
    // First try the plugin's read_resource hook
    let result = self
      .plugin_driver()
      .normal_module_hooks
      .read_resource
      .call(resource_data, &fs)
      .await?;

    if let Some(content) = result {
      if let Some(true) = self.extract_source_map {
        // Try to extract source map from the content
        let source = match &content {
          Content::String(s) => Cow::Borrowed(s.as_str()),
          Content::Buffer(b) => {
            simdutf8::basic::from_utf8(b).map_or_else(|_| String::from_utf8_lossy(b), Cow::Borrowed)
          }
        };
        let extract_result = extract_source_map_cow(fs, source, resource_data.resource()).await;

        match extract_result {
          Ok(SourceMapExtraction {
            source,
            source_map,
            file_dependencies,
          }) => {
            if let Some(file_dependencies) = file_dependencies {
              dependencies
                .file
                .extend(file_dependencies.into_iter().map(InternedPath::from));
            }

            // Preserve the input type: non-raw JS loaders strip a BOM only from buffers.
            let content = match source {
              Cow::Borrowed(_) => content,
              Cow::Owned(source) if content.is_buffer() => Content::Buffer(source.into_bytes()),
              Cow::Owned(source) => Content::String(source),
            };

            return Ok(Some((content, source_map)));
          }
          Err(e) => diagnostics.push(Diagnostic::warn("extractSourceMap".into(), e)),
        }
      }
      return Ok(Some((content, None)));
    }

    // If no plugin handled it, return None so the default logic can handle it
    Ok(None)
  }

  async fn start_yielding(&self, context: &mut LoaderContext<Self::Context>) -> Result<()> {
    self
      .plugin_driver()
      .normal_module_hooks
      .loader_yield
      .call(context)
      .await
  }

  async fn run_normal_chain(&self, context: &mut LoaderContext<Self::Context>) -> Result<()> {
    let chain = context
      .current_root_chain()
      .expect("normal execution requires a current root chain");
    let is_cache_entry =
      context.current_loader().cache() && context.loader_index == chain.end as i32 - 1;
    if is_cache_entry {
      let loader_index = context.loader_index as usize;
      if context.loader_items[loader_index].filter().is_some()
        && context.loader_items[loader_index].should_skip_normal(context.content())
      {
        context.loader_items[loader_index].set_normal_executed();
        context.loader_index -= 1;
        return Ok(());
      }
    }
    let cache_action = if is_cache_entry {
      before_normal_chain(context).await?
    } else {
      LoaderCacheAction::Disabled
    };
    if matches!(cache_action, LoaderCacheAction::Hit) {
      let chain_start = chain.start;
      for loader_index in chain {
        let state = &context.loader_items[loader_index];
        state.set_normal_executed();
        state.set_finish_called();
      }
      context.loader_index = chain_start as i32 - 1;
      context.merge_dependency_changes();
      return Ok(());
    }

    context.run_normal_chain().await?;
    if let LoaderCacheAction::Miss(state) = cache_action {
      after_normal_chain(context, &state).await;
    }
    Ok(())
  }
}
