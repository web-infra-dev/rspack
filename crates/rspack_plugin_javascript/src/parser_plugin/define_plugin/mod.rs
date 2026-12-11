mod parser;
mod utils;
mod walk_data;

use std::sync::Arc;

use itertools::Itertools;
pub(crate) use parser::DefineParserPlugin;
use rspack_core::{
  Compilation, CompilationParams, CompilerCompilation, ModuleType, NormalModuleFactoryParser,
  ParserAndGenerator, ParserOptions, Plugin,
};
use rspack_error::{Diagnostic, Error, Result, cyan, yellow};
use rspack_hash::RspackHasher;
use rspack_hook::{plugin, plugin_hook};
use rustc_hash::FxHashMap;
use serde_json::Value;

pub(crate) use self::walk_data::WalkData;
use crate::parser_and_generator::JavaScriptParserAndGenerator;

const VALUE_DEP_PREFIX: &str = "rspack/DefinePlugin ";
const VALUE_DEP_MAIN: &str = "rspack/DefinePlugin_hash";

#[derive(Debug)]
struct ConflictingValuesError(String, String, String);

impl ConflictingValuesError {
  fn into_diagnostic(self) -> Diagnostic {
    let Self(key, previous, current) = self;
    // String definitions are JavaScript expressions serialized as JSON for the cache.
    // Decode the outer JSON string so "\"production\"" is displayed as "production".
    let (previous, current) = match (
      serde_json::from_str::<String>(&previous),
      serde_json::from_str::<String>(&current),
    ) {
      (Ok(decoded_previous), Ok(decoded_current)) => (decoded_previous, decoded_current),
      _ => (previous, current),
    };
    let mut warning = Error::warning(format!(
      "DefinePlugin: {} has conflicting values: {} and {}.",
      yellow(&format_args!("'{key}'")),
      cyan(&previous),
      cyan(&current),
    ));
    if key == "process.env.NODE_ENV" {
      warning.help = Some(format!(
        "Check {} and any DefinePlugin entries for this key. Remove the duplicate definition or make the values match.",
        cyan(&"'optimization.nodeEnv'"),
      ));
    }
    warning.into()
  }
}

pub type DefineValue = FxHashMap<String, Value>;

#[plugin]
#[derive(Debug)]
pub struct DefinePlugin {
  walk_data: Arc<WalkData>,
}

impl DefinePlugin {
  pub fn new(definitions: DefineValue) -> Self {
    Self::new_inner(Arc::new(WalkData::new(&definitions)))
  }
}

#[plugin_hook(CompilerCompilation for DefinePlugin, tracing=false)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  compilation.extend_diagnostics(self.walk_data.diagnostics.clone());
  let mut hasher = RspackHasher::new(&compilation.options.output.hash_function);
  // Include earlier plugin instances, and sort keys for a stable hash across processes.
  hasher.update(&compilation.value_cache_versions.get(VALUE_DEP_MAIN));
  for (key, value) in self
    .walk_data
    .tiling_definitions
    .iter()
    .sorted_unstable_by_key(|(key, _)| *key)
  {
    hasher.write(&key.len().to_le_bytes());
    hasher.update(key);
    let cache_key = format!("{VALUE_DEP_PREFIX}{key}");
    if let Some(prev) = compilation.value_cache_versions.get(&cache_key)
      && prev != value
    {
      compilation.push_diagnostic(
        ConflictingValuesError(key.clone(), prev.clone(), value.clone()).into_diagnostic(),
      );
    } else {
      compilation
        .value_cache_versions
        .insert(cache_key, value.clone());
    }
  }
  // Changing a root from literal-only to complex can expose Define uses
  // inside function bodies skipped by the previous dependency walk.
  for root in self.walk_data.complex_roots.iter().sorted_unstable() {
    hasher.write(&root.len().to_le_bytes());
    hasher.update(&root.as_ref());
  }
  compilation.value_cache_versions.insert(
    VALUE_DEP_MAIN.to_string(),
    hasher
      .digest(&compilation.options.output.hash_digest)
      .encoded()
      .to_string(),
  );

  Ok(())
}

#[plugin_hook(NormalModuleFactoryParser for DefinePlugin, tracing=false)]
async fn nmf_parser(
  &self,
  module_type: &ModuleType,
  parser: &mut Box<dyn ParserAndGenerator>,
  _parser_options: Option<&ParserOptions>,
) -> Result<()> {
  if module_type.is_js_like()
    && let Some(parser) = parser.downcast_mut::<JavaScriptParserAndGenerator>()
  {
    parser.add_define_plugin(&self.walk_data);
  }
  Ok(())
}

impl Plugin for DefinePlugin {
  fn name(&self) -> &'static str {
    "rspack.DefinePlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .normal_module_factory_hooks
      .parser
      .tap(nmf_parser::new(self));
    Ok(())
  }
}
