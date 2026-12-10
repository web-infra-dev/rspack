use std::sync::Arc;

use rayon::prelude::*;
use rspack_core::{
  Compilation,
  rspack_sources::{
    BoxSource, CachedSource, ConcatSource, MapOptions, RawStringSource, ReplaceSource, Source,
    SourceExt, SourceMapSource, SourceMapSourceOptions,
  },
};
use rspack_javascript_compiler::{JavaScriptCompiler, minify::JsMinifyOptions};
use rspack_plugin_javascript::{JsPlugin, RenderedModuleFactories};
use swc_config::types::BoolOrDataConfig;
use swc_core::common::{FileName, comments::SingleThreadedComments};

use crate::{MinimizerOptions, PluginOptions, match_object};

const FACTORY_ASSIGNMENT: &str = "__rspack_factory__=";
const STRICT_DIRECTIVE: &str = "\"use strict\";";

pub(super) async fn process_assets(compilation: &mut Compilation, options: &PluginOptions) {
  let hooks = JsPlugin::get_compilation_hooks(compilation.id());
  let hooks = hooks.read().await;
  let Some(capture) = &hooks.factory_minification else {
    return;
  };
  let plans = capture
    .assets
    .lock()
    .expect("factory minification assets lock")
    .extract_if(|filename, _| match_object(options, filename))
    .collect::<Vec<_>>();
  drop(hooks);

  let assets = compilation.assets();
  let parent_span = tracing::Span::current();
  let minified = plans
    .into_par_iter()
    .filter_map(|(filename, plan)| {
      let original = assets.get(&filename)?;
      if original.get_info().minimized.unwrap_or(false)
        || !Arc::ptr_eq(original.get_source()?, &plan.source)
      {
        return None;
      }

      let _guard = parent_span.enter();
      let name = filename.split('?').next().expect("should have filename");
      let source = minify(
        &plan.source,
        &plan.modules,
        name,
        &options.minimizer_options,
      )?;
      Some((filename, source))
    })
    .collect::<Vec<_>>();

  for (filename, source) in minified {
    let asset = compilation
      .assets_mut()
      .get_mut(&filename)
      .expect("the asset being minimized must still exist");
    asset.set_source(Some(source));
    asset.get_info_mut().minimized.replace(true);
  }
}

#[tracing::instrument("SwcJsMinimizerRspackPlugin::minify_module_factories", skip_all)]
fn minify(
  source: &BoxSource,
  modules: &RenderedModuleFactories,
  filename: &str,
  options: &MinimizerOptions,
) -> Option<BoxSource> {
  // Only the factories go through SWC. Leave the asset to the whole-file minifier if the
  // runtime or startup code also needs ASCII escaping.
  if options.format.ascii_only && !is_ascii_outside_table(source, &modules.table) {
    return None;
  }

  // Each factory is parsed as part of a script. Preserve strictness inherited from its chunk
  // with the temporary directive below.
  let options = JsMinifyOptions {
    minify: options.minify.unwrap_or(true),
    compress: options.compress.clone(),
    mangle: options.mangle.clone(),
    format: options.format.clone(),
    ecma: options.ecma.clone(),
    inline_sources_content: true,
    module: Some(false),
    ..Default::default()
  };

  // Finish the factory table in parallel while preserving the renderer's order.
  let factories = modules
    .factories
    .par_iter()
    .map(|factory| minify_factory(factory, filename, modules.strict, &options))
    .collect::<Option<Vec<_>>>()?;
  let mut table = ConcatSource::default();
  table.add(RawStringSource::from_static("{"));
  for factory in factories {
    table.add(factory);
    table.add(RawStringSource::from_static(","));
  }
  table.add(RawStringSource::from_static("}"));

  replace_factory_table(source, &modules.table, &table.boxed())
}

fn minify_factory(
  factory: &BoxSource,
  filename: &str,
  strict: bool,
  options: &JsMinifyOptions,
) -> Option<BoxSource> {
  // The assignment keeps the temporary object live through compression. Putting the factory
  // inside an object preserves the method syntax, its home object, and the emitted module ID.
  let prefix = if strict {
    "\"use strict\";__rspack_factory__={\n"
  } else {
    "__rspack_factory__={\n"
  };
  let input = ConcatSource::new([
    RawStringSource::from_static(prefix).boxed(),
    factory.clone(),
    RawStringSource::from_static("\n};").boxed(),
  ]);
  let input_map = factory
    .mapped()
    .then(|| input.map(&MapOptions::default()))
    .flatten();
  let mut options = options.clone();
  options.source_map = BoolOrDataConfig::from_bool(input_map.is_some());

  let mut output = JavaScriptCompiler::new()
    .minify(
      FileName::Custom(filename.to_owned()),
      input.source().into_string_lossy().into_owned(),
      options,
      None::<fn(&SingleThreadedComments)>,
    )
    .ok()?;

  let code = output
    .code
    .strip_prefix(STRICT_DIRECTIVE)
    .or_else(|| output.code.strip_prefix("'use strict';"))
    .unwrap_or(&output.code);
  let property = code
    .strip_prefix(FACTORY_ASSIGNMENT)?
    .strip_prefix('{')?
    .trim_end_matches(';')
    .strip_suffix('}')?;
  let start = (output.code.len() - code.len() + FACTORY_ASSIGNMENT.len() + 1) as u32;
  let end = start + property.len() as u32;
  let len = output.code.len() as u32;

  match output.map {
    Some(source_map) => {
      let mut source = ReplaceSource::new(SourceMapSource::new(SourceMapSourceOptions {
        value: output.code,
        name: filename,
        source_map,
        original_source: None,
        inner_source_map: input_map,
        remove_original_source: true,
      }));
      source.replace_static(0, start, "", None);
      source.replace_static(end, len, "", None);
      Some(source.boxed())
    }
    None => {
      output.code.truncate(end as usize);
      output.code.replace_range(..start as usize, "");
      Some(RawStringSource::from(output.code).boxed())
    }
  }
}

fn is_ascii_outside_table(source: &BoxSource, table: &BoxSource) -> bool {
  if Arc::ptr_eq(source, table) {
    return true;
  }
  if let Some(cached) = source.as_ref().as_any().downcast_ref::<CachedSource>() {
    return is_ascii_outside_table(cached.inner(), table);
  }
  if let Some(concat) = source.as_ref().as_any().downcast_ref::<ConcatSource>() {
    return concat
      .children()
      .iter()
      .all(|child| is_ascii_outside_table(child, table));
  }
  source.source().as_bytes().is_ascii()
}

/// Rebuild only the path to the table. Generated runtime, startup and init fragments keep
/// their original scopes, including bindings referenced by the factories.
fn replace_factory_table(
  source: &BoxSource,
  table: &BoxSource,
  replacement: &BoxSource,
) -> Option<BoxSource> {
  if Arc::ptr_eq(source, table) {
    return Some(replacement.clone());
  }
  if let Some(cached) = source.as_ref().as_any().downcast_ref::<CachedSource>() {
    return replace_factory_table(cached.inner(), table, replacement);
  }
  let concat = source.as_ref().as_any().downcast_ref::<ConcatSource>()?;
  let children = concat.children();
  let (index, child) = children.iter().enumerate().find_map(|(index, child)| {
    replace_factory_table(child, table, replacement).map(|child| (index, child))
  })?;
  Some(
    ConcatSource::new(
      children[..index]
        .iter()
        .cloned()
        .chain(std::iter::once(child))
        .chain(children[index + 1..].iter().cloned()),
    )
    .boxed(),
  )
}
