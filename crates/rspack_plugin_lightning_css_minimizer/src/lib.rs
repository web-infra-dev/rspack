use std::{
  collections::HashSet,
  hash::Hash,
  sync::{Arc, LazyLock, RwLock},
};

pub use lightningcss::targets::Browsers;
use lightningcss::{
  printer::PrinterOptions,
  stylesheet::{MinifyOptions, ParserFlags, ParserOptions, StyleSheet},
  targets::{Features, Targets},
};
use rayon::prelude::*;
use regex::Regex;
use rspack_core::{
  ChunkUkey, Compilation, CompilationChunkHash, CompilationEmbeddedSourceHash,
  CompilationProcessAssets, CompilationRenderEmbeddedSource, EmbeddedSourceInfo, Module, Plugin,
  SourceType,
  diagnostics::MinifyError,
  rspack_sources::{
    BoxSource, MapOptions, RawStringSource, SourceExt, SourceMap, SourceMapSource,
    SourceMapSourceOptions,
  },
};
use rspack_error::{Diagnostic, Result, ToStringResultToRspackResultExt};
use rspack_hash::RspackHasher;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::asset_condition::{AssetConditions, AssetConditionsObject, match_object};

const PLUGIN_NAME: &str = "rspack.LightningCssMinimizerRspackPlugin";

static CSS_ASSET_REGEXP: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"\.css(\?.*)?$").expect("Invalid RegExp"));

#[derive(Debug, rspack_hash::RspackHash)]
pub struct PluginOptions {
  pub test: Option<AssetConditions>,
  pub include: Option<AssetConditions>,
  pub exclude: Option<AssetConditions>,
  pub remove_unused_local_idents: bool,
  pub minimizer_options: MinimizerOptions,
}

#[derive(Debug, rspack_hash::RspackHash)]
pub struct Draft {
  pub custom_media: bool,
  pub scroll_navigation_controls: bool,
}

#[derive(Debug, rspack_hash::RspackHash)]
pub struct NonStandard {
  pub deep_selector_combinator: bool,
}

#[derive(Debug, rspack_hash::RspackHash)]
pub struct PseudoClasses {
  pub hover: Option<String>,
  pub active: Option<String>,
  pub focus: Option<String>,
  pub focus_visible: Option<String>,
  pub focus_within: Option<String>,
}

#[derive(Debug, rspack_hash::RspackHash)]
pub struct MinimizerOptions {
  pub error_recovery: bool,
  pub include: Option<u32>,
  pub exclude: Option<u32>,
  pub drafts: Option<Draft>,
  pub non_standard: Option<NonStandard>,
  pub unused_symbols: Vec<String>,
  pub pseudo_classes: Option<PseudoClasses>,
  pub targets: Option<Browsers>,
}

#[plugin]
#[derive(Debug)]
pub struct LightningCssMinimizerRspackPlugin {
  options: PluginOptions,
}

impl LightningCssMinimizerRspackPlugin {
  pub fn new(options: PluginOptions) -> Self {
    Self::new_inner(options)
  }
}

#[plugin_hook(CompilationChunkHash for LightningCssMinimizerRspackPlugin)]
async fn chunk_hash(
  &self,
  _compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  hasher: &mut RspackHasher,
) -> Result<()> {
  rspack_hash::RspackHash::hash(&self.options, hasher);
  Ok(())
}

#[plugin_hook(CompilationEmbeddedSourceHash for LightningCssMinimizerRspackPlugin)]
fn embedded_source_hash(
  &self,
  _compilation: &Compilation,
  _module: &dyn Module,
  hasher: &mut RspackHasher,
) -> Result<()> {
  PLUGIN_NAME.hash(hasher);
  rspack_hash::RspackHash::hash(&self.options.minimizer_options, hasher);
  Ok(())
}

#[plugin_hook(CompilationRenderEmbeddedSource for LightningCssMinimizerRspackPlugin)]
async fn render_embedded_source<'a>(
  &self,
  compilation: &Compilation,
  data: BoxSource,
  info: &EmbeddedSourceInfo<'a>,
) -> Result<BoxSource> {
  if info.source_type != SourceType::Css {
    return Ok(data);
  }

  let input = data.source().into_string_lossy();
  if input.is_empty() {
    return Ok(data);
  }

  let map_options = if info.host_type == SourceType::JavaScript {
    compilation
      .options
      .css_devtool()
      .filter(|devtool| devtool.starts_with("inline-"))
      .map(|devtool| MapOptions::new(!devtool.contains("cheap")))
  } else {
    Some(MapOptions::default())
  };
  let input_source_map = map_options.and_then(|options| data.map(&options));
  let filename = info
    .module
    .readable_identifier(&compilation.options.context);

  let minimized = minify_css(
    &self.options.minimizer_options,
    &filename,
    input.into_owned(),
    input_source_map,
    std::iter::empty(),
  )
  .map_err(MinifyError)?;

  Ok(minimized)
}

#[plugin_hook(CompilationProcessAssets for LightningCssMinimizerRspackPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let options = &self.options;
  let minimizer_options = &self.options.minimizer_options;
  let all_warnings: RwLock<Vec<Diagnostic>> = Default::default();
  let condition_object = AssetConditionsObject {
    test: options.test.as_ref(),
    include: options.include.as_ref(),
    exclude: options.exclude.as_ref(),
  };

  compilation
    .assets_mut()
    .par_iter_mut()
    .filter(|(filename, original)| {
      if !CSS_ASSET_REGEXP.is_match(filename) {
        return false;
      }

      let is_matched = match_object(&condition_object, filename);

      !(!is_matched || original.get_info().minimized.unwrap_or(false))
    })
    .try_for_each(|(filename, original)| -> Result<()> {
      if original.get_info().minimized.unwrap_or(false) {
        return Ok(());
      }

      if let Some(original_source) = original.get_source() {
        let input = original_source.source().into_string_lossy().into_owned();
        let input_source_map = original_source.map(&MapOptions::default());
        let extra_unused_symbols = if self.options.remove_unused_local_idents {
          original
            .info
            .css_unused_idents
            .take()
            .into_iter()
            .flatten()
            .map(String::from)
            .collect()
        } else {
          Vec::new()
        };

        let minimized_source = minify_css(
          minimizer_options,
          filename,
          input,
          input_source_map,
          extra_unused_symbols,
        )?;

        original.set_source(Some(minimized_source));
      }
      original.get_info_mut().minimized.replace(true);
      Ok(())
    })
    .map_err(MinifyError)?;

  compilation.extend_diagnostics(all_warnings.into_inner().expect("should lock"));

  Ok(())
}

fn minify_css(
  minimizer_options: &MinimizerOptions,
  filename: &str,
  input: String,
  input_source_map: Option<SourceMap>,
  extra_unused_symbols: impl IntoIterator<Item = String>,
) -> Result<BoxSource> {
  let mut parser_flags = ParserFlags::empty();
  parser_flags.set(
    ParserFlags::CUSTOM_MEDIA,
    matches!(&minimizer_options.drafts, Some(drafts) if drafts.custom_media),
  );
  parser_flags.set(
    ParserFlags::SCROLL_NAVIGATION_CONTROLS,
    matches!(&minimizer_options.drafts, Some(drafts) if drafts.scroll_navigation_controls),
  );
  parser_flags.set(
    ParserFlags::DEEP_SELECTOR_COMBINATOR,
    matches!(&minimizer_options.non_standard, Some(non_standard) if non_standard.deep_selector_combinator),
  );

  let mut source_map = input_source_map
    .as_ref()
    .map(|input_source_map| -> Result<_> {
      let mut sm = parcel_sourcemap::SourceMap::new(input_source_map.source_root().unwrap_or("/"));
      sm.add_source(filename);
      sm.set_source_content(0, &input).to_rspack_result()?;
      Ok(sm)
    })
    .transpose()?;
  let result = {
    let warnings: Arc<RwLock<Vec<_>>> = Default::default();
    let mut stylesheet = StyleSheet::parse(
      &input,
      ParserOptions {
        filename: filename.to_string(),
        css_modules: None,
        source_index: 0,
        error_recovery: minimizer_options.error_recovery,
        warnings: Some(warnings.clone()),
        flags: parser_flags,
      },
    )
    .to_rspack_result()?;

    let targets = Targets {
      browsers: minimizer_options.targets,
      include: minimizer_options
        .include
        .as_ref()
        .map_or(Features::empty(), |include| {
          Features::from_bits_truncate(*include)
        }),
      exclude: minimizer_options
        .exclude
        .as_ref()
        .map_or(Features::empty(), |exclude| {
          Features::from_bits_truncate(*exclude)
        }),
    };
    let mut unused_symbols = HashSet::from_iter(minimizer_options.unused_symbols.clone());
    unused_symbols.extend(extra_unused_symbols);
    stylesheet
      .minify(MinifyOptions {
        targets,
        unused_symbols,
      })
      .to_rspack_result()?;
    // FIXME: Disable the warnings for now, cause it cause too much positive-negative warnings,
    // enable when we have a better way to handle it. let warnings = warnings.read().expect("should lock");
    // all_warnings.write().expect("should lock").extend(
    //   warnings.iter().map(|e| {
    //     if let Some(loc) = &e.loc {
    //       let rope = ropey::Rope::from_str(&input);
    //       let start = rope.line_to_byte(loc.line as usize) + loc.column as usize - 1;
    //       let end = start;
    //       Diagnostic::from(Box::new(Error::from_file(
    //         input.clone(),
    //         start,
    //         end,
    //         "LightningCSS minimize warning".to_string(),
    //         e.to_string(),
    //       )
    //       .with_severity(Severity::Warning)))
    //     } else {
    //       Diagnostic::warn("LightningCSS minimize warning".to_string(), e.to_string())
    //     }
    //   }),
    // );
    stylesheet
      .to_css(PrinterOptions {
        minify: true,
        source_map: source_map.as_mut(),
        project_root: None,
        targets,
        analyze_dependencies: None,
        pseudo_classes: minimizer_options
          .pseudo_classes
          .as_ref()
          .map(|pseudo_classes| lightningcss::stylesheet::PseudoClasses {
            hover: pseudo_classes.hover.as_deref(),
            active: pseudo_classes.active.as_deref(),
            focus: pseudo_classes.focus.as_deref(),
            focus_visible: pseudo_classes.focus_visible.as_deref(),
            focus_within: pseudo_classes.focus_within.as_deref(),
          }),
      })
      .to_rspack_result()?
  };

  let minimized_source = if let Some(source_map) = source_map {
    let source_map = convert_source_map(source_map)?;
    // `parcel_sourcemap` normalizes the source path added via `add_source(filename)`
    // (for example turning `"./one.css"` into `"one.css"`). Use the exact normalized
    // source entry as `SourceMapSourceOptions::name` so `SourceMapSource` matches it
    // against `source_map.sources` and composes `inner_source_map`.
    let source_name = source_map
      .sources()
      .first()
      .map_or(filename, |source| source.as_str())
      .to_string();
    SourceMapSource::new(SourceMapSourceOptions {
      value: result.code,
      name: source_name,
      source_map,
      original_source: Some(Box::from(input)),
      inner_source_map: input_source_map,
      remove_original_source: true,
    })
    .boxed()
  } else {
    RawStringSource::from(result.code).boxed()
  };

  Ok(minimized_source)
}

fn convert_source_map(mut source_map: parcel_sourcemap::SourceMap) -> Result<SourceMap> {
  let mut mappings = Vec::new();
  source_map.write_vlq(&mut mappings).to_rspack_result()?;
  let mappings = String::from_utf8(mappings).to_rspack_result()?;
  Ok(SourceMap::new(
    mappings.into(),
    source_map
      .get_sources()
      .iter()
      .cloned()
      .map(Into::into)
      .collect(),
    source_map
      .get_sources_content()
      .iter()
      .cloned()
      .map(|content| Some(content.into()))
      .collect(),
    source_map
      .get_names()
      .iter()
      .cloned()
      .map(Into::into)
      .collect(),
  ))
}

impl Plugin for LightningCssMinimizerRspackPlugin {
  fn name(&self) -> &'static str {
    PLUGIN_NAME
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compilation_hooks.chunk_hash.tap(chunk_hash::new(self));
    ctx
      .compilation_hooks
      .embedded_source_hash
      .tap(embedded_source_hash::new(self));
    ctx
      .compilation_hooks
      .render_embedded_source
      .tap(render_embedded_source::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    Ok(())
  }
}
