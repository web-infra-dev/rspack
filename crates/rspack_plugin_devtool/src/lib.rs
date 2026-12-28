mod eval_dev_tool_module_plugin;
mod eval_source_map_dev_tool_plugin;
mod generate_debug_id;
mod inline_source_map;
mod module_filename_helpers;
mod source_map_dev_tool_module_options_plugin;
mod source_map_dev_tool_plugin;

use std::{
  borrow::Cow,
  sync::{Arc, LazyLock},
};

pub use eval_dev_tool_module_plugin::*;
pub use eval_source_map_dev_tool_plugin::*;
use futures::future::BoxFuture;
use rspack_core::{
  Compilation, Context, Module, ModuleIdentifier, NormalModule, RuntimeCodeTemplate,
  RuntimeGlobals, runtime_mode::RuntimeMode,
};
use rspack_error::Result;
use rspack_util::{concat_string, identifier::make_paths_absolute};
pub use source_map_dev_tool_module_options_plugin::*;
pub use source_map_dev_tool_plugin::*;

static WEBPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE: LazyLock<ModuleFilenameTemplate> =
  LazyLock::new(|| {
    ModuleFilenameTemplate::String("webpack://[namespace]/[resourcePath]".to_string())
  });
static RSPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE: LazyLock<ModuleFilenameTemplate> =
  LazyLock::new(|| {
    ModuleFilenameTemplate::String("rspack://[namespace]/[resourcePath]".to_string())
  });
static WEBPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE_WITH_HASH: LazyLock<ModuleFilenameTemplate> =
  LazyLock::new(|| {
    ModuleFilenameTemplate::String("webpack://[namespace]/[resourcePath]?[hash]".to_string())
  });
static RSPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE_WITH_HASH: LazyLock<ModuleFilenameTemplate> =
  LazyLock::new(|| {
    ModuleFilenameTemplate::String("rspack://[namespace]/[resourcePath]?[hash]".to_string())
  });

pub(crate) fn default_source_map_module_filename_template(
  runtime_mode: RuntimeMode,
) -> &'static ModuleFilenameTemplate {
  match runtime_mode {
    RuntimeMode::Webpack => &WEBPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE,
    RuntimeMode::Rspack => &RSPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE,
  }
}

pub(crate) fn default_source_map_fallback_module_filename_template(
  runtime_mode: RuntimeMode,
) -> &'static ModuleFilenameTemplate {
  match runtime_mode {
    RuntimeMode::Webpack => &WEBPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE_WITH_HASH,
    RuntimeMode::Rspack => &RSPACK_SOURCE_MAP_MODULE_FILENAME_TEMPLATE_WITH_HASH,
  }
}

fn render_eval(
  module_content: &str,
  runtime_template: &RuntimeCodeTemplate,
  trusted_types: bool,
) -> String {
  if trusted_types {
    let create_script = runtime_template.render_runtime_globals(&RuntimeGlobals::CREATE_SCRIPT);
    concat_string!("eval(", create_script, "(", module_content, "));")
  } else {
    concat_string!("eval(", module_content, ");")
  }
}

pub(crate) fn default_eval_module_filename_template(
  runtime_mode: RuntimeMode,
) -> &'static ModuleFilenameTemplate {
  default_source_map_fallback_module_filename_template(runtime_mode)
}

pub type ModuleFilenameTemplateFn =
  Arc<dyn Fn(ModuleFilenameTemplateFnCtx) -> BoxFuture<'static, Result<String>> + Sync + Send>;

pub struct ModuleFilenameTemplateFnCtx {
  pub identifier: String,
  pub short_identifier: String,
  pub resource: String,
  pub resource_path: String,
  pub absolute_resource_path: String,
  pub relative_resource_path: Option<String>,
  pub loaders: String,
  pub all_loaders: String,
  pub query: String,
  pub module_id: String,
  pub hash: String,
  pub namespace: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SourceReference {
  Source(Arc<str>),
  Module(ModuleIdentifier),
}

pub(crate) fn module_filename_cache_token<'a>(
  module: &'a dyn Module,
  context: &Context,
) -> Cow<'a, str> {
  match module.downcast_ref::<NormalModule>() {
    Some(normal_module) => normal_module.user_request(),
    None => module.readable_identifier(context),
  }
}

fn resolve_source_reference(compilation: &Compilation, source: &str) -> SourceReference {
  let Some(stripped) = source
    .strip_prefix("webpack://")
    .or_else(|| source.strip_prefix("rspack://"))
  else {
    return SourceReference::Source(Arc::from(source));
  };

  let source = make_paths_absolute(compilation.options.context.as_str(), stripped);
  let identifier = ModuleIdentifier::from(source.as_str());
  match compilation
    .get_module_graph()
    .module_by_identifier(&identifier)
  {
    Some(module) => SourceReference::Module(module.identifier()),
    None => SourceReference::Source(Arc::from(source)),
  }
}
