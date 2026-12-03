use std::{
  collections::HashSet,
  sync::{Arc, LazyLock, RwLock},
};

pub use lightningcss::targets::Browsers;
use lightningcss::{
  printer::{Printer, PrinterOptions},
  rules::{CssRule, CssRuleList},
  stylesheet::{MinifyOptions, ParserFlags, ParserOptions, StyleSheet},
  targets::{Features, Targets},
  traits::ToCss,
};
use rayon::prelude::*;
use regex::Regex;
use rspack_core::{
  ChunkUkey, Compilation, CompilationChunkHash, CompilationProcessAssets, Plugin,
  diagnostics::MinifyError,
  rspack_sources::{
    MapOptions, RawStringSource, SourceExt, SourceMap, SourceMapSource, SourceMapSourceOptions,
  },
};
use rspack_error::{Diagnostic, Result, ToStringResultToRspackResultExt};
use rspack_hash::RspackHasher;
use rspack_hook::{plugin, plugin_hook};
use rspack_util::{
  asset_condition::{AssetConditions, AssetConditionsObject, match_object},
  fx_hash::FxHashSet,
};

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
            let mut sm =
              parcel_sourcemap::SourceMap::new(input_source_map.source_root().unwrap_or("/"));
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
              filename: filename.clone(),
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
              .map_or(Features::empty(), |include| Features::from_bits_truncate(*include)),
            exclude: minimizer_options
              .exclude
              .as_ref()
              .map_or(Features::empty(), |exclude| Features::from_bits_truncate(*exclude)),
          };
          let mut unused_symbols = HashSet::from_iter(minimizer_options.unused_symbols.clone());
          if self.options.remove_unused_local_idents
            && let Some(css_unused_idents) = original.info.css_unused_idents.take()
          {
            unused_symbols.extend(css_unused_idents.into_iter().map(String::from));
          }
          stylesheet
            .minify(MinifyOptions {
              targets,
              unused_symbols,
            })
            .to_rspack_result()?;
          let mut dedup_buf = String::new();
          deduplicate_rules(
            &mut stylesheet.rules,
            targets,
            minimizer_options.pseudo_classes.as_ref(),
            &mut dedup_buf,
          );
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
              pseudo_classes: to_lightningcss_pseudo_classes(
                minimizer_options.pseudo_classes.as_ref(),
              ),
            })
            .to_rspack_result()?
        };

        let minimized_source = if let Some(mut source_map) = source_map {
          SourceMapSource::new(SourceMapSourceOptions {
            value: result.code,
            name: filename,
            source_map: SourceMap::from_json(
              source_map
                .to_json(None)
                .to_rspack_result()?,
            )
            .expect("should be able to generate source-map"),
            original_source: Some(Box::from(input)),
            inner_source_map: input_source_map,
            remove_original_source: true,
          })
          .boxed()
        } else {
          RawStringSource::from(result.code).boxed()
        };

        original.set_source(Some(minimized_source));
      }
      original.get_info_mut().minimized.replace(true);
      Ok(())
    }).map_err(MinifyError)?;

  compilation.extend_diagnostics(all_warnings.into_inner().expect("should lock"));

  Ok(())
}

impl Plugin for LightningCssMinimizerRspackPlugin {
  fn name(&self) -> &'static str {
    "rspack.LightningCssMinimizerRspackPlugin"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compilation_hooks.chunk_hash.tap(chunk_hash::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    Ok(())
  }
}

fn to_lightningcss_pseudo_classes(
  pseudo_classes: Option<&PseudoClasses>,
) -> Option<lightningcss::stylesheet::PseudoClasses<'_>> {
  pseudo_classes.map(|pseudo_classes| lightningcss::stylesheet::PseudoClasses {
    hover: pseudo_classes.hover.as_deref(),
    active: pseudo_classes.active.as_deref(),
    focus: pseudo_classes.focus.as_deref(),
    focus_visible: pseudo_classes.focus_visible.as_deref(),
    focus_within: pseudo_classes.focus_within.as_deref(),
  })
}

fn contains_layer_rule(rule: &CssRule<'_>) -> bool {
  match rule {
    CssRule::LayerBlock(_) | CssRule::LayerStatement(_) => true,
    CssRule::Import(import) => import.layer.is_some(),
    CssRule::Media(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::Supports(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::Container(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::Scope(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::StartingStyle(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::Style(r) => r.rules.0.iter().any(contains_layer_rule),
    CssRule::Nesting(r) => r.style.rules.0.iter().any(contains_layer_rule),
    _ => false,
  }
}

fn is_dedupable_rule(rule: &CssRule<'_>) -> bool {
  matches!(
    rule,
    CssRule::Style(_)
      | CssRule::Media(_)
      | CssRule::Supports(_)
      | CssRule::Container(_)
      | CssRule::Keyframes(_)
      | CssRule::FontFace(_)
      | CssRule::Viewport(_)
      | CssRule::Scope(_)
      | CssRule::StartingStyle(_)
  ) && !contains_layer_rule(rule)
}

fn deduplicate_rules(
  rules: &mut CssRuleList<'_>,
  targets: Targets,
  pseudo_classes: Option<&PseudoClasses>,
  buf: &mut String,
) {
  for rule in &mut rules.0 {
    match rule {
      CssRule::Media(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      CssRule::Supports(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      CssRule::Container(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      CssRule::Scope(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      CssRule::StartingStyle(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      CssRule::LayerBlock(r) => deduplicate_rules(&mut r.rules, targets, pseudo_classes, buf),
      _ => {}
    }
  }

  if rules.0.len() < 2 {
    return;
  }

  // Scan from last to first so the last identical rule wins, preserving CSS cascade order.
  let mut seen: FxHashSet<String> = FxHashSet::default();
  let mut has_removed = false;
  for idx in (0..rules.0.len()).rev() {
    if !is_dedupable_rule(&rules.0[idx]) {
      continue;
    }
    buf.clear();
    let mut printer = Printer::new(
      buf,
      PrinterOptions {
        minify: true,
        source_map: None,
        project_root: None,
        targets,
        analyze_dependencies: None,
        pseudo_classes: to_lightningcss_pseudo_classes(pseudo_classes),
      },
    );
    if rules.0[idx].to_css(&mut printer).is_err() || buf.is_empty() {
      continue;
    }
    if seen.contains(buf.as_str()) {
      rules.0[idx] = CssRule::Ignored;
      has_removed = true;
    } else {
      seen.insert(buf.clone());
    }
  }

  if has_removed {
    rules.0.retain(|rule| !matches!(rule, CssRule::Ignored));
  }
}
