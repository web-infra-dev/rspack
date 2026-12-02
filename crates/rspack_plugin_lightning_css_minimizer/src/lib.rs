use std::{
  collections::HashSet,
  hash::{Hash, Hasher},
  sync::{Arc, LazyLock, RwLock},
};

pub use lightningcss::targets::Browsers;
use lightningcss::{
  declaration::DeclarationBlock,
  printer::PrinterOptions,
  rules::{CssRule, CssRuleList, style::StyleRule},
  stylesheet::{MinifyOptions, ParserFlags, ParserOptions, StyleSheet},
  targets::{Features, Targets},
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
  fx_hash::{FxHashMap, FxHasher},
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
          deduplicate_rules(&mut stylesheet.rules);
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
              pseudo_classes: minimizer_options.pseudo_classes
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

fn hash_declarations(declarations: &DeclarationBlock<'_>, hasher: &mut FxHasher) {
  declarations.declarations.len().hash(hasher);
  declarations.important_declarations.len().hash(hasher);
  for property in &declarations.declarations {
    property.property_id().hash(hasher);
  }
  for property in &declarations.important_declarations {
    property.property_id().hash(hasher);
  }
}

fn hash_rule_list_sample(rules: &CssRuleList<'_>, hasher: &mut FxHasher) {
  rules.0.len().hash(hasher);
  for rule in rules.0.iter().take(4) {
    hash_dedupable_rule(rule).hash(hasher);
  }
  if rules.0.len() > 4
    && let Some(last) = rules.0.last()
  {
    hash_dedupable_rule(last).hash(hasher);
  }
}

fn hash_style_rule(style: &StyleRule<'_>, hasher: &mut FxHasher) {
  style.vendor_prefix.hash(hasher);
  style.selectors.hash(hasher);
  hash_declarations(&style.declarations, hasher);
  hash_rule_list_sample(&style.rules, hasher);
}

fn hash_dedupable_rule(rule: &CssRule<'_>) -> Option<u64> {
  let mut hasher = FxHasher::default();
  match rule {
    CssRule::Style(style) => {
      0u8.hash(&mut hasher);
      hash_style_rule(style, &mut hasher);
    }
    CssRule::Media(media) => {
      1u8.hash(&mut hasher);
      media.query.media_queries.len().hash(&mut hasher);
      hash_rule_list_sample(&media.rules, &mut hasher);
    }
    CssRule::Supports(supports) => {
      2u8.hash(&mut hasher);
      hash_rule_list_sample(&supports.rules, &mut hasher);
    }
    CssRule::Container(container) => {
      3u8.hash(&mut hasher);
      container.name.is_some().hash(&mut hasher);
      hash_rule_list_sample(&container.rules, &mut hasher);
    }
    CssRule::Keyframes(keyframes) => {
      4u8.hash(&mut hasher);
      keyframes.vendor_prefix.hash(&mut hasher);
      keyframes.name.hash(&mut hasher);
      keyframes.keyframes.len().hash(&mut hasher);
    }
    CssRule::FontFace(font_face) => {
      5u8.hash(&mut hasher);
      font_face.properties.len().hash(&mut hasher);
      for prop in &font_face.properties {
        std::mem::discriminant(prop).hash(&mut hasher);
      }
    }
    CssRule::Viewport(viewport) => {
      6u8.hash(&mut hasher);
      viewport.vendor_prefix.hash(&mut hasher);
      hash_declarations(&viewport.declarations, &mut hasher);
    }
    CssRule::Scope(scope) => {
      7u8.hash(&mut hasher);
      scope.scope_start.hash(&mut hasher);
      scope.scope_end.hash(&mut hasher);
      hash_rule_list_sample(&scope.rules, &mut hasher);
    }
    CssRule::StartingStyle(starting) => {
      8u8.hash(&mut hasher);
      hash_rule_list_sample(&starting.rules, &mut hasher);
    }
    CssRule::Nesting(nesting) => {
      9u8.hash(&mut hasher);
      hash_style_rule(&nesting.style, &mut hasher);
    }
    CssRule::NestedDeclarations(nested) => {
      10u8.hash(&mut hasher);
      hash_declarations(&nested.declarations, &mut hasher);
    }
    _ => return None,
  }
  Some(hasher.finish())
}

fn style_rules_eq<'i>(a: &StyleRule<'i>, b: &StyleRule<'i>) -> bool {
  a.vendor_prefix == b.vendor_prefix
    && a.selectors == b.selectors
    && a.declarations == b.declarations
    && rule_lists_eq(&a.rules, &b.rules)
}

fn rule_lists_eq<'i>(a: &CssRuleList<'i>, b: &CssRuleList<'i>) -> bool {
  a.0.len() == b.0.len()
    && a
      .0
      .iter()
      .zip(b.0.iter())
      .all(|(ra, rb)| rules_eq_ignoring_loc(ra, rb))
}

fn rules_eq_ignoring_loc<'i>(a: &CssRule<'i>, b: &CssRule<'i>) -> bool {
  match (a, b) {
    (CssRule::Style(a), CssRule::Style(b)) => style_rules_eq(a, b),
    (CssRule::Media(a), CssRule::Media(b)) => {
      a.query == b.query && rule_lists_eq(&a.rules, &b.rules)
    }
    (CssRule::Supports(a), CssRule::Supports(b)) => {
      a.condition == b.condition && rule_lists_eq(&a.rules, &b.rules)
    }
    (CssRule::Container(a), CssRule::Container(b)) => {
      a.name == b.name && a.condition == b.condition && rule_lists_eq(&a.rules, &b.rules)
    }
    (CssRule::Keyframes(a), CssRule::Keyframes(b)) => {
      a.vendor_prefix == b.vendor_prefix && a.name == b.name && a.keyframes == b.keyframes
    }
    (CssRule::FontFace(a), CssRule::FontFace(b)) => a.properties == b.properties,
    (CssRule::Viewport(a), CssRule::Viewport(b)) => {
      a.vendor_prefix == b.vendor_prefix && a.declarations == b.declarations
    }
    (CssRule::Scope(a), CssRule::Scope(b)) => {
      a.scope_start == b.scope_start
        && a.scope_end == b.scope_end
        && rule_lists_eq(&a.rules, &b.rules)
    }
    (CssRule::StartingStyle(a), CssRule::StartingStyle(b)) => rule_lists_eq(&a.rules, &b.rules),
    (CssRule::Nesting(a), CssRule::Nesting(b)) => style_rules_eq(&a.style, &b.style),
    (CssRule::NestedDeclarations(a), CssRule::NestedDeclarations(b)) => {
      a.declarations == b.declarations
    }
    (CssRule::LayerBlock(a), CssRule::LayerBlock(b)) => {
      a.name == b.name && rule_lists_eq(&a.rules, &b.rules)
    }
    (CssRule::LayerStatement(a), CssRule::LayerStatement(b)) => a.names == b.names,
    _ => a == b,
  }
}

fn deduplicate_rules(rules: &mut CssRuleList<'_>) {
  for rule in &mut rules.0 {
    match rule {
      CssRule::Media(r) => deduplicate_rules(&mut r.rules),
      CssRule::Supports(r) => deduplicate_rules(&mut r.rules),
      CssRule::Container(r) => deduplicate_rules(&mut r.rules),
      CssRule::Scope(r) => deduplicate_rules(&mut r.rules),
      CssRule::StartingStyle(r) => deduplicate_rules(&mut r.rules),
      CssRule::LayerBlock(r) => deduplicate_rules(&mut r.rules),
      CssRule::Style(r) if !r.rules.0.is_empty() => deduplicate_rules(&mut r.rules),
      CssRule::Nesting(r) if !r.style.rules.0.is_empty() => deduplicate_rules(&mut r.style.rules),
      _ => {}
    }
  }

  if rules.0.len() < 2 {
    return;
  }

  // Scan from last to first so the last identical rule wins, preserving CSS cascade order.
  let mut seen: FxHashMap<u64, Vec<usize>> = FxHashMap::default();
  let mut has_removed = false;
  for idx in (0..rules.0.len()).rev() {
    let Some(hash) = hash_dedupable_rule(&rules.0[idx]) else {
      continue;
    };
    let bucket = seen.entry(hash).or_default();
    if bucket
      .iter()
      .any(|&kept_idx| rules_eq_ignoring_loc(&rules.0[kept_idx], &rules.0[idx]))
    {
      rules.0[idx] = CssRule::Ignored;
      has_removed = true;
    } else {
      bucket.push(idx);
    }
  }

  if has_removed {
    rules.0.retain(|rule| !matches!(rule, CssRule::Ignored));
  }
}
