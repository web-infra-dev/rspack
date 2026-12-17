use std::{
  fmt::{Display, Formatter},
  hash::Hasher,
  sync::{LazyLock, Mutex, mpsc},
};

use cow_utils::CowUtils;
use once_cell::sync::OnceCell;
use rayon::prelude::*;
use regex::Regex;
use rspack_core::{
  AssetInfo, CacheValue, ChunkUkey, Compilation, CompilationAsset, CompilationParams,
  CompilationProcessAssets, CompilerCompilation, Etag, Plugin,
  cache::{CachedMinimizeEntry, CachedMinimizeSource, CachedSourceMap},
  diagnostics::MinifyError,
  rspack_sources::{
    BoxSource, ConcatSource, MapOptions, RawStringSource, ReplaceSource, SourceExt,
    SourceMapSource,
    cacheable::{BytesStr, SourceMapInput},
  },
};
use rspack_error::{Diagnostic, Result};
use rspack_hash::RspackHasher;
use rspack_hook::{plugin, plugin_hook};
use rspack_javascript_compiler::JavaScriptCompiler;
use rspack_paths::Utf8Path as Path;
use rspack_plugin_javascript::{JavascriptModulesChunkHash, JsPlugin};
use rspack_regex::RspackRegex;
use rspack_util::{
  asset_condition::AssetConditions,
  fx_hash::{FxHashMap, FxHashSet, FxHasher},
};
use swc_config::types::BoolOrDataConfig;
use swc_core::{
  base::config::JsMinifyFormatOptions,
  common::comments::{CommentKind, SingleThreadedComments},
};
pub use swc_ecma_minifier::option::{
  MangleOptions,
  terser::{TerserCompressorOptions, TerserEcmaVersion},
};

const PLUGIN_NAME: &str = "rspack.SwcJsMinimizerRspackPlugin";

static JAVASCRIPT_ASSET_REGEXP: LazyLock<Regex> =
  LazyLock::new(|| Regex::new(r"\.[cm]?js(\?.*)?$").expect("Invalid RegExp"));

#[derive(Debug, Hash, rspack_hash::RspackHash)]
pub struct PluginOptions {
  pub test: Option<AssetConditions>,
  pub include: Option<AssetConditions>,
  pub exclude: Option<AssetConditions>,
  pub extract_comments: Option<ExtractComments>,
  pub minimizer_options: MinimizerOptions,
}

#[derive(Debug, Default)]
pub struct MinimizerOptions {
  pub ecma: TerserEcmaVersion,
  pub minify: Option<bool>,
  pub compress: BoolOrDataConfig<TerserCompressorOptions>,
  pub mangle: BoolOrDataConfig<MangleOptions>,
  pub format: JsMinifyFormatOptions,
  pub module: Option<bool>,

  /// Internal fields for hashing only.
  /// This guaranteed these field should only be readonly.
  /// Otherwise, hash would be generated with inconsistencies.
  pub __compress_cache: OnceCell<BoolOrDataConfig<String>>,
  pub __mangle_cache: OnceCell<BoolOrDataConfig<String>>,
  pub __format_cache: OnceCell<String>,
}

impl rspack_hash::RspackHash for MinimizerOptions {
  fn hash(&self, state: &mut RspackHasher) {
    rspack_hash::RspackHash::hash(
      self
        .__format_cache
        .get_or_init(|| simd_json::to_string(&self.format).expect("Should be able to serialize")),
      state,
    );
    rspack_hash::RspackHash::hash(
      self.__compress_cache.get_or_init(|| {
        self
          .compress
          .as_ref()
          .map(|v| simd_json::to_string(v).expect("Should be able to serialize"))
      }),
      state,
    );
    rspack_hash::RspackHash::hash(
      self.__mangle_cache.get_or_init(|| {
        self
          .mangle
          .as_ref()
          .map(|v| simd_json::to_string(v).expect("Should be able to serialize"))
      }),
      state,
    );
  }
}

impl std::hash::Hash for MinimizerOptions {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self
      .__format_cache
      .get_or_init(|| simd_json::to_string(&self.format).expect("Should be able to serialize"))
      .hash(state);
    self
      .__compress_cache
      .get_or_init(|| {
        self
          .compress
          .as_ref()
          .map(|v| simd_json::to_string(v).expect("Should be able to serialize"))
      })
      .hash(state);
    self
      .__mangle_cache
      .get_or_init(|| {
        self
          .mangle
          .as_ref()
          .map(|v| simd_json::to_string(v).expect("Should be able to serialize"))
      })
      .hash(state);
  }
}

#[derive(Debug, Hash)]
pub enum OptionWrapper<T: std::fmt::Debug + std::hash::Hash> {
  Default,
  Disabled,
  Custom(T),
}

impl<T: std::fmt::Debug + std::hash::Hash> Display for OptionWrapper<T> {
  fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
    f.write_str(match self {
      OptionWrapper::Default => "default",
      OptionWrapper::Disabled => "disabled",
      OptionWrapper::Custom(_) => "custom",
    })
  }
}

impl<T: std::fmt::Debug + std::hash::Hash + rspack_hash::RspackHash> rspack_hash::RspackHash
  for OptionWrapper<T>
{
  fn hash(&self, state: &mut RspackHasher) {
    rspack_hash::RspackHash::hash(&self.to_string(), state);
    if let OptionWrapper::Custom(value) = self {
      rspack_hash::RspackHash::hash(value, state);
    }
  }
}

#[derive(Debug, rspack_hash::RspackHash)]
pub struct ExtractComments {
  pub condition: String,
  pub condition_flags: String,
  pub banner: OptionWrapper<String>,
}

impl std::hash::Hash for ExtractComments {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.condition.as_str().hash(state);
    self.condition_flags.as_str().hash(state);
    self.banner.hash(state);
  }
}

fn extract_comments(
  comments: &SingleThreadedComments,
  condition: Option<&RspackRegex>,
) -> Option<BoxSource> {
  let (leading, trailing) = comments.borrow_all();
  let mut extracted = FxHashSet::default();
  for comment in leading.values().chain(trailing.values()).flatten() {
    let text = comment.text.as_ref();
    let matches = if let Some(condition) = condition {
      condition.test(text)
    } else {
      text.trim_start_matches('*').starts_with('!')
        || text.contains("@lic")
        || text.contains("@preserve")
        || text.contains("@cc_on")
    };
    if matches {
      extracted.insert(match comment.kind {
        CommentKind::Line => format!("//{text}"),
        CommentKind::Block => format!("/*{text}*/"),
      });
    }
  }
  if extracted.is_empty() {
    return None;
  }
  let mut extracted = extracted.into_iter().collect::<Vec<_>>();
  extracted.sort_unstable();
  Some(RawStringSource::from(extracted.join("\n\n")).boxed())
}

#[plugin]
#[derive(Debug)]
pub struct SwcJsMinimizerRspackPlugin {
  options: PluginOptions,
  options_hash: u64,
}

impl SwcJsMinimizerRspackPlugin {
  pub fn new(options: PluginOptions) -> Self {
    use std::hash::Hash;

    let mut hasher = FxHasher::default();
    PLUGIN_NAME.hash(&mut hasher);
    options.hash(&mut hasher);
    let options_hash = hasher.finish();
    Self::new_inner(options, options_hash)
  }
}

#[plugin_hook(CompilerCompilation for SwcJsMinimizerRspackPlugin)]
async fn compilation(
  &self,
  compilation: &mut Compilation,
  _params: &mut CompilationParams,
) -> Result<()> {
  let hooks = JsPlugin::get_compilation_hooks_mut(compilation.id());
  let mut hooks = hooks.write().await;
  hooks.chunk_hash.tap(js_chunk_hash::new(self));
  Ok(())
}

#[plugin_hook(JavascriptModulesChunkHash for SwcJsMinimizerRspackPlugin)]
async fn js_chunk_hash(
  &self,
  _compilation: &Compilation,
  _chunk_ukey: &ChunkUkey,
  hasher: &mut RspackHasher,
) -> Result<()> {
  rspack_hash::RspackHash::hash(&self.options, hasher);
  Ok(())
}

#[plugin_hook(CompilationProcessAssets for SwcJsMinimizerRspackPlugin, stage = Compilation::PROCESS_ASSETS_STAGE_OPTIMIZE_SIZE)]
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
  let options = &self.options;
  let minimizer_options = &self.options.minimizer_options;

  let cache = compilation.get_cache(PLUGIN_NAME);
  let persistent = compilation.cache.has_file_cache();

  let (tx, rx) = mpsc::channel::<Vec<Diagnostic>>();
  // collect all extracted comments info
  let all_extracted_comments = Mutex::new(FxHashMap::default());
  let condition = options
    .extract_comments
    .as_ref()
    .filter(|extract| {
      // Only specialize the exact flagless pattern from SwcJsMinimizerPlugin.ts.
      !extract.condition_flags.is_empty() || extract.condition != r"@preserve|@lic|@cc_on|^\**!"
    })
    .map(|extract_comment| {
      RspackRegex::with_flags(
        extract_comment.condition.as_ref(),
        extract_comment.condition_flags.as_ref(),
      )
      .unwrap_or_else(|_| {
        panic!(
          "`/{}/{}` is invalid extractComments condition",
          extract_comment.condition, extract_comment.condition_flags
        )
      })
    });
  let enter_span = tracing::Span::current();

  let mut assets = compilation
    .assets_mut()
    .par_iter_mut()
    .filter(|(filename, original)| {
      // propagate span in rayon to keep parent relation
      let is_matched = match_object(options, filename);

      !(!is_matched || original.get_info().minimized.unwrap_or(false))
    })
    .map(|(filename, original)| {
      let size = original.get_source().map_or(0, |source| source.size());
      (size, filename, original)
    })
    .collect::<Vec<_>>();
  assets.par_sort_unstable_by(|(a_size, a_name, _), (b_size, b_name, _)| {
    b_size.cmp(a_size).then_with(|| a_name.cmp(b_name))
  });

  assets
    .into_iter()
    .map(|(_, asset_filename, original)| (asset_filename, original))
    .par_bridge()
    .try_for_each_with(tx, |tx, (asset_filename, original)| -> Result<()> {
      let _guard = enter_span.enter();
      let filename = asset_filename.split('?').next().expect("Should have filename");
      if let Some(original_source) = original.get_source() {
        let is_module = get_is_module(minimizer_options, original, filename);

        let cache_item = cache.as_ref().map(|cache| {
          // Identical JavaScript can come from different input maps.
          let input = SourceMapInput::new(original_source.as_ref(), persistent);
          let etag = Etag::from(format!(
            "{:016x}",
            minimize_cache_hash(input.hash, self.options_hash, filename, is_module)
          ));
          // Older entries already included the license banner. Keep their layout
          // separate because the file cache decodes the value before checking the etag.
          let item = cache.get_item_cache(&format!("output|{asset_filename}"), Some(etag));
          (cache, item, input)
        });
        let (source, extracted_comments) = if let Some((cache, item, input)) = &cache_item
          && let Some(cached) = item.get::<CachedMinimizeEntry>()
          && let Some(source) = restore_source(&cached.source, input, filename)
        {
          cache.record_reuse();
          (source, cached.extracted_comments.clone())
        } else {
          let input = original_source.source().into_string_lossy().into_owned();
          let input_source_map = original_source.map(&MapOptions::default());

          let js_minify_options = rspack_javascript_compiler::minify::JsMinifyOptions {
            minify: minimizer_options.minify.unwrap_or(true),
            compress: minimizer_options.compress.clone(),
            mangle: minimizer_options.mangle.clone(),
            format: minimizer_options.format.clone(),
            ecma: minimizer_options.ecma.clone(),
            source_map: BoolOrDataConfig::from_bool(input_source_map.is_some()),
            inline_sources_content: true, /* Using true so original_source can be None in SourceMapSource */
            module: is_module,
            ..Default::default()
          };
          let mut extracted_comments = None;
          let comments_op = |comments: &SingleThreadedComments| {
            extracted_comments = extract_comments(comments, condition.as_ref());
          };

          let mut output = match JavaScriptCompiler::new().minify(
            swc_core::common::FileName::Custom(filename.to_string()),
            input,
            js_minify_options,
            input_source_map,
            options.extract_comments.as_ref().map(|_| comments_op),
          ) {
            Ok(output) => output,
            Err(e) => {
              let errors = e.into_inner().into_iter().map(|err| {
                let mut d = Diagnostic::from(MinifyError(err));
                d.file = Some(filename.into());
                d
              }).collect();
              tx.send(errors)?;
              return Ok(());
            }
          };

          let mut cached_source = None;
          let source = if let Some(map) = output.map {
            output.code.shrink_to_fit();
            let code = BytesStr::from_string(output.code);
            if persistent
              && let Some((_, _, input)) = &cache_item
              && let Some(map) = CachedSourceMap::new(input, &map, true, false)
            {
              cached_source = Some(CachedMinimizeSource::Mapped {
                code: code.clone(),
                map: Box::new(map),
              });
            }
            SourceMapSource::from_shared(code, filename, map).boxed()
          } else {
            RawStringSource::from(output.code).boxed()
          };

          if let Some((_, item, _)) = cache_item {
            item.store(CacheValue::new(CachedMinimizeEntry {
              source: cached_source.unwrap_or_else(|| CachedMinimizeSource::Source(source.clone())),
              extracted_comments: extracted_comments.clone(),
            }));
          }
          (source, extracted_comments)
        };

        let source = if let (Some(comments), Some(options)) = (extracted_comments, &options.extract_comments) {
          let comments_filename = format!("{filename}.LICENSE.txt");
          let source = with_banner(source, &comments_filename, &options.banner);
          all_extracted_comments.lock().expect("all_extracted_comments lock failed")
            .insert(comments_filename, comments);
          source
        } else {
          source
        };
        original.set_source(Some(source));
        original.get_info_mut().minimized.replace(true);
      }

      Ok(())
    })?;

  compilation.extend_diagnostics(rx.into_iter().flatten().collect::<Vec<_>>());

  for (filename, comments) in all_extracted_comments
    .into_inner()
    .expect("all_extracted_comments lock failed")
  {
    compilation.emit_asset(
      filename,
      CompilationAsset::new(
        Some(comments),
        AssetInfo {
          minimized: Some(true),
          ..Default::default()
        },
      ),
    );
  }

  Ok(())
}

fn restore_source(
  cached: &CachedMinimizeSource,
  input: &SourceMapInput,
  filename: &str,
) -> Option<BoxSource> {
  match cached {
    CachedMinimizeSource::Source(source) => Some(source.clone()),
    CachedMinimizeSource::Mapped { code, map } => {
      Some(SourceMapSource::from_shared(code.clone(), filename, map.restore(input)?).boxed())
    }
  }
}

// The cache holds the unwrapped output. Apply the same license banner on hits and misses.
fn with_banner(
  source: BoxSource,
  comments_filename: &str,
  banner: &OptionWrapper<String>,
) -> BoxSource {
  let banner = match banner {
    OptionWrapper::Disabled => return source,
    OptionWrapper::Default => {
      let relative = Path::new(comments_filename)
        .file_name()
        .expect("license filename");
      format!("/*! LICENSE: {} */", relative.cow_replace('\\', "/"))
    }
    OptionWrapper::Custom(value) => format!("/*! {value} */"),
  };
  let mut prefix = {
    let code = source.source();
    let code = code.into_string_lossy();
    if code.starts_with("#!") {
      code
        .split_inclusive('\n')
        .next()
        .unwrap_or_default()
        .to_owned()
    } else {
      String::new()
    }
  };
  let body = if prefix.is_empty() {
    source
  } else {
    // Remove the shebang from the mapped source before putting it above the banner.
    let mut body = ReplaceSource::new(source);
    body.replace_static(0, prefix.len() as u32, "", None);
    if !prefix.ends_with('\n') {
      prefix.push('\n');
    }
    body.boxed()
  };
  prefix.push_str(&banner);
  prefix.push('\n');
  ConcatSource::new([RawStringSource::from(prefix).boxed(), body]).boxed()
}

fn minimize_cache_hash(
  input_hash: u64,
  options_hash: u64,
  filename: &str,
  is_module: Option<bool>,
) -> u64 {
  use std::hash::Hash;

  let mut hasher = FxHasher::default();
  input_hash.hash(&mut hasher);
  options_hash.hash(&mut hasher);
  filename.hash(&mut hasher);
  is_module.hash(&mut hasher);
  hasher.finish()
}

fn get_is_module(
  minimizer_options: &MinimizerOptions,
  asset: &CompilationAsset,
  filename: &str,
) -> Option<bool> {
  minimizer_options
    .module
    .or(asset.info.javascript_module)
    .or_else(|| {
      filename
        .ends_with(".mjs")
        .then_some(true)
        .or_else(|| filename.ends_with(".cjs").then_some(false))
    })
}

pub fn match_object(obj: &PluginOptions, str: &str) -> bool {
  if let Some(condition) = &obj.test {
    if !condition.try_match(str) {
      return false;
    }
  } else if !JAVASCRIPT_ASSET_REGEXP.is_match(str) {
    return false;
  }
  if let Some(condition) = &obj.include
    && !condition.try_match(str)
  {
    return false;
  }
  if let Some(condition) = &obj.exclude
    && condition.try_match(str)
  {
    return false;
  }

  true
}

impl Plugin for SwcJsMinimizerRspackPlugin {
  fn name(&self) -> &'static str {
    PLUGIN_NAME
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx.compiler_hooks.compilation.tap(compilation::new(self));
    ctx
      .compilation_hooks
      .process_assets
      .tap(process_assets::new(self));
    Ok(())
  }
}
