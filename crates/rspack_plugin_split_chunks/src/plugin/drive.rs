use rspack_core::Compilation;
use rspack_hook::define_hook;

define_hook!(
  SplitChunksSeparateCssSourceTypes: SeriesBail(compilation: &Compilation) -> bool,
  tracing = false
);

#[derive(Debug, Default)]
pub struct SplitChunksPluginHooks {
  pub separate_css_source_types: SplitChunksSeparateCssSourceTypesHook,
}
