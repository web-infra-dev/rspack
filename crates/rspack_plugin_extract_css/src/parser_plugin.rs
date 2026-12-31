use rspack_core::{BoxDependency, DependencyRange};
use rspack_plugin_javascript::{JavascriptParserPlugin, visitors::JavascriptParser};
use serde::Deserialize;

use crate::{css_dependency::CssDependency, plugin::PLUGIN_NAME};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssExtractJsonData {
  pub identifier: String,
  pub content: String,
  pub context: String,
  pub media: Option<String>,
  pub supports: Option<String>,
  pub source_map: Option<String>,
  pub identifier_index: u32,
  pub layer: Option<String>,
}

#[derive(Debug, Default)]
pub struct PluginCssExtractParserPlugin;

#[rspack_plugin_javascript::implemented_javascript_parser_hooks]
impl<'p, 'a> JavascriptParserPlugin<'p, 'a> for PluginCssExtractParserPlugin {
  fn finish(&self, parser: &mut JavascriptParser<'p>) -> Option<bool> {
    let metadata = parser
      .parse_meta
      .remove(PLUGIN_NAME)?
      .into_any()
      .downcast::<String>()
      .ok()?;
    let data = serde_json::from_str::<Vec<CssExtractJsonData>>(&metadata).ok()?;
    if data.is_empty() {
      return None;
    }

    parser.build_info.strict = true;
    for (index, item) in data.into_iter().enumerate() {
      parser.add_dependency(BoxDependency::new(CssDependency::new(
        item.identifier,
        parser.get_module_layer().cloned(),
        item.layer,
        item.content,
        item.context,
        item.media,
        item.supports,
        item.source_map,
        item.identifier_index,
        DependencyRange::new(index as u32, (index + 1) as u32),
      )));
    }
    None
  }
}
