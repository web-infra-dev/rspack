use std::{
  fmt::Formatter,
  ptr::NonNull,
  sync::{Arc, LazyLock},
};

use derive_more::Debug;
use futures::future::BoxFuture;
use napi::{
  Either,
  bindgen_prelude::{Buffer, Either3, FnArgs},
};
use napi_derive::napi;
use regex::Regex;
use rspack_core::{
  AssetGeneratorDataUrl, AssetGeneratorDataUrlFnCtx, AssetGeneratorDataUrlOptions,
  AssetGeneratorOptions, AssetInlineGeneratorOptions, AssetParserDataUrl,
  AssetParserDataUrlOptions, AssetParserOptions, AssetResourceGeneratorOptions, CodeFilter,
  CssAutoOrModuleParserOptions, CssGeneratorOptions, CssModuleGeneratorOptions,
  CssModuleParserOptions, CssParserImport, CssParserImportContext, CssParserOptions,
  DescriptionData, DynamicImportFetchPriority, DynamicImportMode, ExportPresenceMode, FuncUseCtx,
  GeneratorOptions, GeneratorOptionsMap, ImportMeta, ImportMetaOptions,
  JavascriptParserCommonjsExportsOption, JavascriptParserCommonjsOptions,
  JavascriptParserCreateRequire, JavascriptParserOptions, JavascriptParserOrder,
  JavascriptParserUrl, JavascriptParserWorkerOptions, JavascriptParserWorkerUrl,
  JsonGeneratorOptions, JsonParserOptions, LoaderCacheMetadata, LoaderFilter, LoaderMetadata,
  LoaderParallelOptions, LoaderReferenceMap, ModuleNoParseRule, ModuleNoParseRules,
  ModuleNoParseTestFn, ModuleOptions, ModuleRule, ModuleRuleEffect, ModuleRuleEnforce,
  ModuleRuleMatcher, ModuleRuleUse, ModuleRuleUseLoader, ModuleRuleUseLoaderInner, OverrideStrict,
  ParseOption, ParserOptions, ParserOptionsMap, TypeReexportPresenceMode,
};
use rspack_error::error;
use rspack_regex::RspackRegex;
use rustc_hash::FxHashMap as HashMap;

use crate::{
  compiler_scoped_tsfn::CompilerScopedTsFnHandle as ThreadsafeFunction, filename::JsFilename,
  module::ModuleObject, options::raw_resolve::RawResolveOptions,
};

/// `loader` is for both JS and Rust loaders.
/// `options` is
///   - a `None` on rust side and handled by js side `getOptions` when
/// using with `loader`.
///   - a `Some(string)` on rust side, deserialized by `serde_json::from_str`
/// and passed to rust side loader in [get_builtin_loader] when using with
/// `builtin_loader`.
#[napi(object, object_to_js = false)]
#[derive(Debug)]
pub struct RawModuleRuleUse {
  pub loader: String,
  pub options: Option<String>,
  pub ident: Option<String>,
  pub metadata: Option<RawLoaderMetadata>,
}

#[napi(object)]
#[derive(Debug, Clone, Copy)]
pub struct RawLoaderParallelOptions {
  pub max_workers: Option<u32>,
}

#[napi(object, object_to_js = false)]
#[derive(Debug)]
pub struct RawLoaderMetadata {
  pub options_cache_key: Option<String>,
  #[napi(ts_type = "string | RegExp")]
  pub code_filter: Option<Either<String, RspackRegex>>,
  pub parallel: Option<Either<bool, RawLoaderParallelOptions>>,
}

pub(crate) fn into_loader_filter(value: Either<String, RspackRegex>) -> LoaderFilter {
  let code = match value {
    Either::A(value) => CodeFilter::String(value),
    Either::B(value) => CodeFilter::Regexp(value),
  };
  LoaderFilter::new(Some(code))
}

fn into_loader_parallel(
  value: Either<bool, RawLoaderParallelOptions>,
) -> Option<LoaderParallelOptions> {
  match value {
    Either::A(false) => None,
    Either::A(true) => Some(LoaderParallelOptions { max_workers: None }),
    Either::B(options) => Some(LoaderParallelOptions {
      max_workers: options.max_workers,
    }),
  }
}

fn into_loader_metadata(loader: &str, value: RawLoaderMetadata) -> Option<Arc<LoaderMetadata>> {
  let cache = value.options_cache_key.map(|options_cache_key| {
    let loader_name = rspack_core::parse_resource(loader).path.into_string();
    LoaderCacheMetadata {
      loader_name,
      options_cache_key,
    }
  });
  let filter = value.code_filter.map(into_loader_filter);
  let parallel = value.parallel.and_then(into_loader_parallel);
  if cache.is_none() && filter.is_none() && parallel.is_none() {
    return None;
  }
  Some(Arc::new(LoaderMetadata {
    cache,
    filter,
    parallel,
  }))
}

#[rspack_napi_macros::tagged_union]
pub enum RawRuleSetCondition {
  string(String),
  #[napi(ts_type = "RegExp")]
  regexp(RspackRegex),
  logical(Vec<RawRuleSetLogicalConditions>),
  array(Vec<RawRuleSetCondition>),
  #[napi(ts_type = r#"(value: string) => boolean"#)]
  func(ThreadsafeFunction<serde_json::Value, bool>),
}

impl std::fmt::Debug for RawRuleSetCondition {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      RawRuleSetCondition::string(s) => write!(f, "RawRuleSetCondition::string({s:?})"),
      RawRuleSetCondition::regexp(r) => write!(f, "RawRuleSetCondition::regexp({r:?})"),
      RawRuleSetCondition::logical(l) => write!(f, "RawRuleSetCondition::logical({l:?})"),
      RawRuleSetCondition::array(a) => write!(f, "RawRuleSetCondition::array({a:?})"),
      RawRuleSetCondition::func(_) => write!(f, "RawRuleSetCondition::func(...)"),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawRuleSetLogicalConditions {
  pub and: Option<Vec<RawRuleSetCondition>>,
  pub or: Option<Vec<RawRuleSetCondition>>,
  pub not: Option<RawRuleSetCondition>,
}

impl TryFrom<RawRuleSetLogicalConditions> for rspack_core::RuleSetLogicalConditions {
  type Error = rspack_error::Error;

  fn try_from(value: RawRuleSetLogicalConditions) -> rspack_error::Result<Self> {
    let and = value
      .and
      .map(|i| {
        i.into_iter()
          .map(TryFrom::try_from)
          .collect::<rspack_error::Result<Vec<_>>>()
      })
      .transpose()?;
    let or = value
      .or
      .map(|i| {
        i.into_iter()
          .map(TryFrom::try_from)
          .collect::<rspack_error::Result<Vec<_>>>()
      })
      .transpose()?;
    let not = value.not.map(TryFrom::try_from).transpose()?;
    Ok(Self::new(and, or, not))
  }
}

impl TryFrom<RawRuleSetCondition> for rspack_core::RuleSetCondition {
  type Error = rspack_error::Error;

  fn try_from(x: RawRuleSetCondition) -> rspack_error::Result<Self> {
    let result = match x {
      RawRuleSetCondition::string(s) => Self::String(s),
      RawRuleSetCondition::regexp(r) => Self::Regexp(r),
      RawRuleSetCondition::logical(mut l) => {
        let l = l.get_mut(0).ok_or_else(|| {
          error!("TODO: use Box after https://github.com/napi-rs/napi-rs/issues/1500 landed")
        })?;
        let l = std::mem::take(l);
        Self::Logical(Box::new(rspack_core::RuleSetLogicalConditions::try_from(
          l,
        )?))
      }
      RawRuleSetCondition::array(a) => Self::array(
        a.into_iter()
          .map(|i| i.try_into())
          .collect::<rspack_error::Result<Vec<_>>>()?,
      ),
      RawRuleSetCondition::func(f) => Self::Func(Box::new(move |data| {
        let data = data.to_value();
        let f = f.clone();
        Box::pin(async move { f.call_with_sync(data).await })
      })),
    };

    Ok(result)
  }
}

impl TryFrom<RawRuleSetCondition> for rspack_core::RuleSetConditionWithEmpty {
  type Error = rspack_error::Error;

  fn try_from(x: RawRuleSetCondition) -> rspack_error::Result<Self> {
    Ok(Self::new(x.try_into()?))
  }
}

type ThreadsafeUse = ThreadsafeFunction<RawFuncUseCtx, Vec<RawModuleRuleUse>>;

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawModuleRule {
  pub r#as: Option<String>,
  /// A conditional match matching an absolute path + query + fragment.
  /// Note:
  ///   This is a custom matching rule not initially designed by webpack.
  ///   Only for single-threaded environment interoperation purpose.
  pub rspack_resource: Option<RawRuleSetCondition>,
  /// A condition matcher matching an absolute path.
  pub test: Option<RawRuleSetCondition>,
  pub include: Option<RawRuleSetCondition>,
  pub exclude: Option<RawRuleSetCondition>,
  /// A condition matcher matching an absolute path.
  pub resource: Option<RawRuleSetCondition>,
  /// A condition matcher against the resource query.
  pub resource_query: Option<RawRuleSetCondition>,
  pub resource_fragment: Option<RawRuleSetCondition>,
  pub description_data: Option<HashMap<String, RawRuleSetCondition>>,
  pub with: Option<HashMap<String, RawRuleSetCondition>>,
  pub side_effects: Option<bool>,
  #[napi(ts_type = "RawModuleRuleUse[] | ((arg: RawFuncUseCtx) => RawModuleRuleUse[])")]
  pub r#use: Option<Either<Vec<RawModuleRuleUse>, ThreadsafeUse>>,
  pub r#type: Option<String>,
  pub layer: Option<String>,
  pub parser: Option<RawParserOptions>,
  pub generator: Option<RawGeneratorOptions>,
  pub resolve: Option<RawResolveOptions>,
  pub issuer: Option<RawRuleSetCondition>,
  pub issuer_layer: Option<RawRuleSetCondition>,
  pub dependency: Option<RawRuleSetCondition>,
  pub phase: Option<RawRuleSetCondition>,
  pub scheme: Option<RawRuleSetCondition>,
  pub mimetype: Option<RawRuleSetCondition>,
  pub one_of: Option<Vec<RawModuleRule>>,
  pub rules: Option<Vec<RawModuleRule>>,
  /// Specifies the category of the loader. No value means normal loader.
  #[napi(ts_type = "'pre' | 'post'")]
  pub enforce: Option<String>,
  /// Whether to extract source maps from the module.
  pub extract_source_map: Option<bool>,
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawParserOptions {
  #[napi(
    ts_type = r#""asset" | "css" | "css/auto" | "css/global" | "css/module" | "javascript" | "javascript/auto" | "javascript/dynamic" | "javascript/esm" | "json""#
  )]
  pub r#type: String,
  pub asset: Option<RawAssetParserOptions>,
  pub css: Option<RawCssParserOptions>,
  pub css_auto: Option<RawCssAutoOrModuleParserOptions>,
  pub css_global: Option<RawCssModuleParserOptions>,
  pub css_module: Option<RawCssAutoOrModuleParserOptions>,
  pub javascript: Option<RawJavascriptParserOptions>,
  pub json: Option<RawJsonParserOptions>,
}

impl From<RawParserOptions> for ParserOptions {
  fn from(value: RawParserOptions) -> Self {
    match value.r#type.as_str() {
      "asset" => Self::Asset(
        value
          .asset
          .expect("should have an \"asset\" when RawParserOptions.type is \"asset\"")
          .into(),
      ),
      "javascript" => Self::Javascript(
        value
          .javascript
          .expect("should have an \"javascript\" when RawParserOptions.type is \"javascript\"")
          .into(),
      ),
      "javascript/auto" => Self::JavascriptAuto(
        value
          .javascript
          .expect("should have an \"javascript\" when RawParserOptions.type is \"javascript/auto\"")
          .into(),
      ),
      "javascript/dynamic" => Self::JavascriptDynamic(
        value
          .javascript
          .expect(
            "should have an \"javascript\" when RawParserOptions.type is \"javascript/dynamic\"",
          )
          .into(),
      ),
      "javascript/esm" => Self::JavascriptEsm(
        value
          .javascript
          .expect("should have an \"javascript\" when RawParserOptions.type is \"javascript/esm\"")
          .into(),
      ),
      "css" => Self::Css(
        value
          .css
          .expect("should have an \"css\" when RawParserOptions.type is \"css\"")
          .into(),
      ),
      "css/auto" => Self::CssAutoOrModule(
        value
          .css_auto
          .expect("should have an \"css_auto\" when RawParserOptions.type is \"css/auto\"")
          .into(),
      ),
      "css/global" => Self::CssModule(
        value
          .css_global
          .expect("should have an \"css_global\" when RawParserOptions.type is \"css/global\"")
          .into(),
      ),
      "css/module" => Self::CssAutoOrModule(
        value
          .css_module
          .expect("should have an \"css_module\" when RawParserOptions.type is \"css/module\"")
          .into(),
      ),
      "json" => Self::Json(
        value
          .json
          .expect("should have an \"json\" when RawParserOptions.type is \"json\"")
          .into(),
      ),
      _ => panic!(
        "Failed to resolve the RawParserOptions.type {}.",
        value.r#type
      ),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawJavascriptParserOptions {
  pub dynamic_import_mode: Option<String>,
  pub dynamic_url: Option<bool>,
  pub dynamic_import_preload: Option<String>,
  pub dynamic_import_prefetch: Option<String>,
  pub dynamic_import_fetch_priority: Option<String>,
  pub url: Option<String>,
  pub expr_context_critical: Option<bool>,
  pub unknown_context_critical: Option<bool>,
  pub wrapped_context_critical: Option<bool>,
  pub strict_this_context_on_imports: Option<bool>,
  #[napi(ts_type = "RegExp")]
  pub wrapped_context_reg_exp: Option<RspackRegex>,
  pub exports_presence: Option<String>,
  pub import_exports_presence: Option<String>,
  pub reexport_exports_presence: Option<String>,
  #[napi(ts_type = "boolean | Array<string> | RawJavascriptParserWorkerOptions")]
  pub worker: Option<Either3<bool, Vec<String>, RawJavascriptParserWorkerOptions>>,
  pub override_strict: Option<String>,
  #[napi(ts_type = "string | Record<string, boolean>")]
  pub import_meta: Option<Either<String, RawImportMetaOptions>>,
  pub commonjs_magic_comments: Option<bool>,
  #[napi(ts_type = "boolean | string")]
  pub create_require: Option<Either<bool, String>>,
  #[napi(ts_type = "boolean | { exports?: boolean | 'skipInEsm' }")]
  pub commonjs: Option<Either<bool, RawJavascriptParserCommonjsOptions>>,
  pub defer_import: Option<bool>,
  pub source_import: Option<bool>,

  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub require_alias: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub require_as_expression: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub require_dynamic: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub require_resolve: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub import_dynamic: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub type_reexports_presence: Option<String>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub jsx: Option<bool>,
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  pub import_meta_resolve: Option<bool>,
  /// Flag top-level exported functions as side-effect-free for pure-function-based tree shaking.
  /// This option is experimental in Rspack only and subject to change or be removed anytime.
  /// @experimental
  #[napi(js_name = "pureFunctions")]
  pub pure_functions: Option<Vec<String>>,
}

pub type RawImportMetaOptions = HashMap<String, bool>;

#[napi(object)]
#[derive(Debug)]
pub struct RawJavascriptParserCommonjsOptions {
  #[napi(ts_type = "boolean | 'skipInEsm'")]
  pub exports: Option<Either<bool, RawJavascriptParserCommonjsExports>>,
}

#[napi(object)]
#[derive(Debug)]
pub struct RawJavascriptParserWorkerOptions {
  pub alias: Option<Vec<String>>,
  pub url: Option<String>,
}

#[napi(string_enum)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawJavascriptParserCommonjsExports {
  #[napi(value = "skipInEsm")]
  SkipInEsm,
}

impl From<RawJavascriptParserOptions> for JavascriptParserOptions {
  fn from(value: RawJavascriptParserOptions) -> Self {
    Self {
      dynamic_import_mode: value
        .dynamic_import_mode
        .map(|v| DynamicImportMode::from(v.as_str())),
      dynamic_import_preload: value
        .dynamic_import_preload
        .map(|v| JavascriptParserOrder::from(v.as_str())),
      dynamic_import_prefetch: value
        .dynamic_import_prefetch
        .map(|v| JavascriptParserOrder::from(v.as_str())),
      dynamic_import_fetch_priority: value
        .dynamic_import_fetch_priority
        .map(|x| DynamicImportFetchPriority::from(x.as_str())),
      url: value.url.map(|v| JavascriptParserUrl::from(v.as_str())),
      dynamic_url: value.dynamic_url,
      expr_context_critical: value.expr_context_critical,
      unknown_context_critical: value.unknown_context_critical,
      wrapped_context_reg_exp: value.wrapped_context_reg_exp,
      wrapped_context_critical: value.wrapped_context_critical,
      strict_this_context_on_imports: value.strict_this_context_on_imports,
      exports_presence: value
        .exports_presence
        .map(|e| ExportPresenceMode::from(e.as_str())),
      import_exports_presence: value
        .import_exports_presence
        .map(|e| ExportPresenceMode::from(e.as_str())),
      reexport_exports_presence: value
        .reexport_exports_presence
        .map(|e| ExportPresenceMode::from(e.as_str())),
      type_reexports_presence: value
        .type_reexports_presence
        .map(|e| TypeReexportPresenceMode::from(e.as_str())),
      worker: value.worker.map(|worker| match worker {
        Either3::A(flag) => JavascriptParserWorkerOptions::new(
          if flag {
            vec!["...".to_string()]
          } else {
            vec![]
          },
          None,
        ),
        Either3::B(alias) => JavascriptParserWorkerOptions::new(alias, None),
        Either3::C(options) => JavascriptParserWorkerOptions {
          alias: options.alias,
          url: options
            .url
            .and_then(|url| JavascriptParserWorkerUrl::from(url.as_str())),
        },
      }),
      override_strict: value
        .override_strict
        .map(|e| OverrideStrict::from(e.as_str())),
      import_meta: value.import_meta.map(|e| match e {
        Either::A(value) => ImportMeta::from(value.as_str()),
        Either::B(value) => ImportMeta::Granular(ImportMetaOptions::new(value)),
      }),
      require_alias: value.require_alias,
      require_as_expression: value.require_as_expression,
      require_dynamic: value.require_dynamic,
      require_resolve: value.require_resolve,
      commonjs: value.commonjs.map(|commonjs| match commonjs {
        Either::A(flag) => JavascriptParserCommonjsOptions {
          exports: JavascriptParserCommonjsExportsOption::from(flag),
        },
        Either::B(options) => {
          let exports =
            options
              .exports
              .map_or(
                JavascriptParserCommonjsExportsOption::Enable,
                |exports| match exports {
                  Either::A(flag) => JavascriptParserCommonjsExportsOption::from(flag),
                  Either::B(RawJavascriptParserCommonjsExports::SkipInEsm) => {
                    JavascriptParserCommonjsExportsOption::SkipInEsm
                  }
                },
              );
          JavascriptParserCommonjsOptions { exports }
        }
      }),
      import_dynamic: value.import_dynamic,
      commonjs_magic_comments: value.commonjs_magic_comments,
      create_require: value
        .create_require
        .map(|create_require| match create_require {
          Either::A(true) => {
            JavascriptParserCreateRequire::Enabled("createRequire from module".to_string())
          }
          Either::A(false) => JavascriptParserCreateRequire::Disabled,
          Either::B(value) => JavascriptParserCreateRequire::Enabled(value),
        }),
      jsx: value.jsx,
      defer_import: value.defer_import,
      source_import: value.source_import,
      import_meta_resolve: value.import_meta_resolve,
      side_effects_free: value
        .pure_functions
        .map(|functions| functions.into_iter().collect()),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawJsonGeneratorOptions {
  #[napi(js_name = "JSONParse")]
  pub json_parse: Option<bool>,
}

impl From<RawJsonGeneratorOptions> for JsonGeneratorOptions {
  fn from(value: RawJsonGeneratorOptions) -> Self {
    Self {
      json_parse: value.json_parse,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawAssetParserOptions {
  pub data_url_condition: Option<RawAssetParserDataUrl>,
}

impl From<RawAssetParserOptions> for AssetParserOptions {
  fn from(value: RawAssetParserOptions) -> Self {
    Self {
      data_url_condition: value.data_url_condition.map(|i| i.into()),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawAssetParserDataUrl {
  #[napi(ts_type = r#""options""#)]
  pub r#type: String,
  pub options: Option<RawAssetParserDataUrlOptions>,
  // TODO: pub function
}

impl From<RawAssetParserDataUrl> for AssetParserDataUrl {
  fn from(value: RawAssetParserDataUrl) -> Self {
    match value.r#type.as_str() {
      "options" => Self::Options(
        value
          .options
          .expect("should have an \"options\" when RawAssetParserDataUrl.type is \"options\"")
          .into(),
      ),
      _ => panic!(
        "Failed to resolve the RawAssetParserDataUrl.type {}. Expected type is `options`.",
        value.r#type
      ),
    }
  }
}

#[derive(Debug, Clone, Default)]
#[napi(object)]
pub struct RawAssetParserDataUrlOptions {
  pub max_size: Option<f64>,
}

impl From<RawAssetParserDataUrlOptions> for AssetParserDataUrlOptions {
  fn from(value: RawAssetParserDataUrlOptions) -> Self {
    Self {
      max_size: value.max_size,
    }
  }
}

// Use tuple to pass arguments separately to JS function
#[derive(Debug)]
#[napi(object)]
pub struct RawCssImportContext {
  pub url: String,
  pub media: Option<String>,
  pub resource_path: String,
  pub supports: Option<String>,
  pub layer: Option<String>,
}

type RawCssImportFn = ThreadsafeFunction<RawCssImportContext, bool>;

fn convert_import_option(import: Option<Either<bool, RawCssImportFn>>) -> Option<CssParserImport> {
  import.map(|i| match i {
    Either::A(b) => CssParserImport::Bool(b),
    Either::B(f) => CssParserImport::Func(Arc::new(move |args: CssParserImportContext| {
      let f = f.clone();
      Box::pin(async move {
        f.call_with_sync(RawCssImportContext {
          url: args.url,
          media: args.media,
          resource_path: args.resource_path,
          supports: args.supports,
          layer: args.layer,
        })
        .await
      })
    })),
  })
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawCssParserOptions {
  #[napi(ts_type = r#""link" | "text" | "css-style-sheet" | "style""#)]
  pub export_type: Option<String>,
  pub named_exports: Option<bool>,
  pub url: Option<bool>,
  #[napi(js_name = "import")]
  pub r#import: Option<bool>,
  #[napi(
    ts_type = "boolean | ((context: { url: string, media: string | undefined, resourcePath: string, supports: string | undefined, layer: string | undefined }) => boolean)"
  )]
  pub resolve_import: Option<Either<bool, RawCssImportFn>>,
}

impl From<RawCssParserOptions> for CssParserOptions {
  fn from(value: RawCssParserOptions) -> Self {
    Self {
      export_type: value.export_type.map(Into::into),
      named_exports: value.named_exports,
      url: value.url,
      r#import: value.r#import,
      resolve_import: convert_import_option(value.resolve_import),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawCssModuleParserOptions {
  #[napi(ts_type = r#""link" | "text" | "css-style-sheet" | "style""#)]
  pub export_type: Option<String>,
  pub named_exports: Option<bool>,
  pub url: Option<bool>,
  #[napi(js_name = "import")]
  pub r#import: Option<bool>,
  #[napi(
    ts_type = "boolean | ((context: { url: string, media: string | undefined, resourcePath: string, supports: string | undefined, layer: string | undefined }) => boolean)"
  )]
  pub resolve_import: Option<Either<bool, RawCssImportFn>>,
  pub animation: Option<bool>,
  pub container: Option<bool>,
  pub custom_idents: Option<bool>,
  pub dashed_idents: Option<bool>,
  #[napi(js_name = "function")]
  pub r#function: Option<bool>,
  pub grid: Option<bool>,
}

impl From<RawCssModuleParserOptions> for CssModuleParserOptions {
  fn from(value: RawCssModuleParserOptions) -> Self {
    Self {
      export_type: value.export_type.map(Into::into),
      named_exports: value.named_exports,
      url: value.url,
      r#import: value.r#import,
      resolve_import: convert_import_option(value.resolve_import),
      animation: value.animation,
      container: value.container,
      custom_idents: value.custom_idents,
      dashed_idents: value.dashed_idents,
      r#function: value.r#function,
      grid: value.grid,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawCssAutoOrModuleParserOptions {
  #[napi(ts_type = r#""link" | "text" | "css-style-sheet" | "style""#)]
  pub export_type: Option<String>,
  pub named_exports: Option<bool>,
  pub url: Option<bool>,
  #[napi(js_name = "import")]
  pub r#import: Option<bool>,
  #[napi(
    ts_type = "boolean | ((context: { url: string, media: string | undefined, resourcePath: string, supports: string | undefined, layer: string | undefined }) => boolean)"
  )]
  pub resolve_import: Option<Either<bool, RawCssImportFn>>,
  pub animation: Option<bool>,
  pub container: Option<bool>,
  pub custom_idents: Option<bool>,
  pub dashed_idents: Option<bool>,
  #[napi(js_name = "function")]
  pub r#function: Option<bool>,
  pub grid: Option<bool>,
  pub pure: Option<bool>,
}

impl From<RawCssAutoOrModuleParserOptions> for CssAutoOrModuleParserOptions {
  fn from(value: RawCssAutoOrModuleParserOptions) -> Self {
    Self {
      export_type: value.export_type.map(Into::into),
      named_exports: value.named_exports,
      url: value.url,
      r#import: value.r#import,
      resolve_import: convert_import_option(value.resolve_import),
      animation: value.animation,
      container: value.container,
      custom_idents: value.custom_idents,
      dashed_idents: value.dashed_idents,
      r#function: value.r#function,
      grid: value.grid,
      pure: value.pure,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawJsonParserOptions {
  pub exports_depth: Option<u32>,
  #[napi(ts_type = "(source: string) => string")]
  pub parse: Option<ThreadsafeFunction<String, String>>,
}

impl From<RawJsonParserOptions> for JsonParserOptions {
  fn from(value: RawJsonParserOptions) -> Self {
    let parse = match value.parse {
      Some(f) => ParseOption::Func(Arc::new(move |s: String| {
        let f = f.clone();
        Box::pin(async move { f.call_with_sync(s).await })
      })),
      _ => ParseOption::None,
    };

    Self {
      exports_depth: value.exports_depth,
      parse,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawGeneratorOptions {
  #[napi(
    ts_type = r#""asset" | "asset/inline" | "asset/resource" | "css" | "css/auto" | "css/global" | "css/module" | "json""#
  )]
  pub r#type: String,
  pub asset: Option<RawAssetGeneratorOptions>,
  pub asset_inline: Option<RawAssetInlineGeneratorOptions>,
  pub asset_resource: Option<RawAssetResourceGeneratorOptions>,
  pub css: Option<RawCssGeneratorOptions>,
  pub css_auto: Option<RawCssModuleGeneratorOptions>,
  pub css_global: Option<RawCssModuleGeneratorOptions>,
  pub css_module: Option<RawCssModuleGeneratorOptions>,
  pub json: Option<RawJsonGeneratorOptions>,
}

impl From<RawGeneratorOptions> for GeneratorOptions {
  fn from(value: RawGeneratorOptions) -> Self {
    match value.r#type.as_str() {
      "asset" => Self::Asset(
        value
          .asset
          .expect("should have an \"asset\" when RawGeneratorOptions.type is \"asset\"")
          .into(),
      ),
      "asset/inline" => Self::AssetInline(
        value
          .asset_inline
          .expect(
            "should have an \"asset_inline\" when RawGeneratorOptions.type is \"asset/inline\"",
          )
          .into(),
      ),
      "asset/resource" => Self::AssetResource(
        value
          .asset_resource
          .expect(
            "should have an \"asset_resource\" when RawGeneratorOptions.type is \"asset/resource\"",
          )
          .into(),
      ),
      "css" => Self::Css(
        value
          .css
          .expect("should have an \"css\" when RawGeneratorOptions.type is \"css\"")
          .into(),
      ),
      "css/auto" => Self::CssModule(
        value
          .css_auto
          .expect("should have an \"css_auto\" when RawGeneratorOptions.type is \"css/auto\"")
          .into(),
      ),
      "css/global" => Self::CssModule(
        value
          .css_global
          .expect("should have an \"css_global\" when RawGeneratorOptions.type is \"css/global\"")
          .into(),
      ),
      "css/module" => Self::CssModule(
        value
          .css_module
          .expect("should have an \"css_module\" when RawGeneratorOptions.type is \"css/module\"")
          .into(),
      ),
      "json" => Self::Json(
        value
          .json
          .expect("should have an \"json\" when RawGeneratorOptions.type is \"json\"")
          .into(),
      ),
      _ => panic!(
        r#"Failed to resolve the RawGeneratorOptions.type {}."#,
        value.r#type
      ),
    }
  }
}

#[derive(Default, Debug)]
#[napi(object, object_to_js = false)]
pub struct RawAssetGeneratorOptions {
  pub emit: Option<bool>,
  pub filename: Option<JsFilename>,
  pub output_path: Option<JsFilename>,
  #[napi(ts_type = "\"auto\" | JsFilename")]
  pub public_path: Option<JsFilename>,
  #[debug(skip)]
  #[napi(
    ts_type = "RawAssetGeneratorDataUrlOptions | ((source: Buffer, context: RawAssetGeneratorDataUrlFnCtx) => string)"
  )]
  pub data_url: Option<RawAssetGeneratorDataUrl>,

  #[napi(ts_type = r#""url" | "preserve""#)]
  pub import_mode: Option<String>,
  pub binary: Option<bool>,
}

impl From<RawAssetGeneratorOptions> for AssetGeneratorOptions {
  fn from(value: RawAssetGeneratorOptions) -> Self {
    Self {
      emit: value.emit,
      filename: value.filename.map(|i| i.into()),
      output_path: value.output_path.map(|i| i.into()),
      public_path: value.public_path.map(|i| i.into()),
      data_url: value
        .data_url
        .map(|i| RawAssetGeneratorDataUrlWrapper(i).into()),
      import_mode: value.import_mode.map(|n| n.into()),
      binary: value.binary,
    }
  }
}

#[derive(Default, Debug)]
#[napi(object, object_to_js = false)]
pub struct RawAssetInlineGeneratorOptions {
  #[debug(skip)]
  #[napi(
    ts_type = "RawAssetGeneratorDataUrlOptions | ((source: Buffer, context: RawAssetGeneratorDataUrlFnCtx) => string)"
  )]
  pub data_url: Option<RawAssetGeneratorDataUrl>,
  pub binary: Option<bool>,
}

impl From<RawAssetInlineGeneratorOptions> for AssetInlineGeneratorOptions {
  fn from(value: RawAssetInlineGeneratorOptions) -> Self {
    Self {
      data_url: value
        .data_url
        .map(|i| RawAssetGeneratorDataUrlWrapper(i).into()),
      binary: value.binary,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object, object_to_js = false)]
pub struct RawAssetResourceGeneratorOptions {
  pub emit: Option<bool>,
  pub filename: Option<JsFilename>,
  pub output_path: Option<JsFilename>,
  #[napi(ts_type = "\"auto\" | JsFilename")]
  pub public_path: Option<JsFilename>,
  #[napi(ts_type = r#""url" | "preserve""#)]
  pub import_mode: Option<String>,
  pub binary: Option<bool>,
}

impl From<RawAssetResourceGeneratorOptions> for AssetResourceGeneratorOptions {
  fn from(value: RawAssetResourceGeneratorOptions) -> Self {
    Self {
      emit: value.emit,
      filename: value.filename.map(|i| i.into()),
      output_path: value.output_path.map(|i| i.into()),
      public_path: value.public_path.map(|i| i.into()),
      import_mode: value.import_mode.map(|i| i.into()),
      binary: value.binary,
    }
  }
}

type RawAssetGeneratorDataUrl = Either<
  RawAssetGeneratorDataUrlOptions,
  ThreadsafeFunction<FnArgs<(Buffer, RawAssetGeneratorDataUrlFnCtx)>, String>,
>;
struct RawAssetGeneratorDataUrlWrapper(RawAssetGeneratorDataUrl);

#[napi(object)]
pub struct RawAssetGeneratorDataUrlFnCtx {
  pub filename: String,
  #[napi(ts_type = "Module")]
  pub module: ModuleObject,
}

impl From<AssetGeneratorDataUrlFnCtx<'_>> for RawAssetGeneratorDataUrlFnCtx {
  fn from(value: AssetGeneratorDataUrlFnCtx) -> Self {
    // AssetGeneratorDataUrlFn may be called during the importModule process,
    // at which point the corresponding Module is not present in compilation.moduleGraph.
    // Therefore, we use a raw pointer to allow JavaScript to access the Module.
    #[allow(clippy::unwrap_used)]
    Self {
      filename: value.filename,
      module: ModuleObject::with_ptr(
        NonNull::new(
          value.module as *const dyn rspack_core::Module as *mut dyn rspack_core::Module,
        )
        .unwrap(),
        value.compilation.compiler_id(),
      ),
    }
  }
}

impl From<RawAssetGeneratorDataUrlWrapper> for AssetGeneratorDataUrl {
  fn from(value: RawAssetGeneratorDataUrlWrapper) -> Self {
    match value.0 {
      Either::A(a) => Self::Options(a.into()),
      Either::B(b) => Self::Func(Arc::new(move |source, ctx| {
        let b = b.clone();
        let source = source.into();
        let ctx = ctx.into();
        Box::pin(async move { b.call_with_sync((source, ctx).into()).await })
      })),
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawAssetGeneratorDataUrlOptions {
  #[napi(ts_type = r#""base64" | "false" | undefined"#)]
  pub encoding: Option<String>,
  pub mimetype: Option<String>,
}

impl From<RawAssetGeneratorDataUrlOptions> for AssetGeneratorDataUrlOptions {
  fn from(value: RawAssetGeneratorDataUrlOptions) -> Self {
    Self {
      encoding: value.encoding.map(|i| i.into()),
      mimetype: value.mimetype,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawCssGeneratorOptions {
  pub exports_only: Option<bool>,
  pub runtime_public_path: Option<bool>,
  pub es_module: Option<bool>,
}

impl From<RawCssGeneratorOptions> for CssGeneratorOptions {
  fn from(value: RawCssGeneratorOptions) -> Self {
    Self {
      exports_only: value.exports_only,
      runtime_public_path: value.runtime_public_path,
      es_module: value.es_module,
    }
  }
}

#[derive(Debug, Default)]
#[napi(object)]
pub struct RawCssModuleGeneratorOptions {
  #[napi(ts_type = r#""as-is" | "camel-case" | "camel-case-only" | "dashes" | "dashes-only""#)]
  pub exports_convention: Option<String>,
  pub exports_only: Option<bool>,
  pub runtime_public_path: Option<bool>,
  pub local_ident_hash_digest: Option<String>,
  pub local_ident_hash_digest_length: Option<u32>,
  pub local_ident_hash_function: Option<String>,
  pub local_ident_hash_salt: Option<String>,
  pub local_ident_name: Option<String>,
  pub es_module: Option<bool>,
}

impl From<RawCssModuleGeneratorOptions> for CssModuleGeneratorOptions {
  fn from(value: RawCssModuleGeneratorOptions) -> Self {
    Self {
      exports_convention: value.exports_convention.map(|s| s.into()),
      exports_only: value.exports_only,
      runtime_public_path: value.runtime_public_path,
      local_ident_hash_digest: value.local_ident_hash_digest.map(|s| s.as_str().into()),
      local_ident_hash_digest_length: value.local_ident_hash_digest_length,
      local_ident_hash_function: value.local_ident_hash_function.map(|s| s.as_str().into()),
      local_ident_hash_salt: value.local_ident_hash_salt.into(),
      local_ident_name: value.local_ident_name.map(|s| s.into()),
      es_module: value.es_module,
    }
  }
}

#[napi(object, object_to_js = false)]
#[derive(Debug)]
pub struct RawModuleOptions {
  pub rules: Vec<RawModuleRule>,
  pub parser: Option<HashMap<String, RawParserOptions>>,
  pub generator: Option<HashMap<String, RawGeneratorOptions>>,
  #[napi(
    ts_type = "string | RegExp | ((request: string) => boolean) | (string | RegExp | ((request: string) => boolean))[]"
  )]
  #[debug(skip)]
  pub no_parse: Option<RawModuleNoParseRules>,
}

#[derive(Debug, Clone)]
#[napi(object)]
pub struct RawFuncUseCtx {
  pub resource: Option<String>,
  pub real_resource: Option<String>,
  pub resource_query: String,
  pub resource_fragment: String,
  pub issuer: String,
  pub issuer_layer: String,
}

impl From<FuncUseCtx> for RawFuncUseCtx {
  fn from(value: FuncUseCtx) -> Self {
    Self {
      resource: value.resource,
      real_resource: value.real_resource,
      resource_query: value.resource_query.unwrap_or_default(),
      resource_fragment: value.resource_fragment.unwrap_or_default(),
      issuer: value.issuer.map_or_default(|s| s.to_string()),
      issuer_layer: value.issuer_layer.unwrap_or_default(),
    }
  }
}

impl RawModuleRule {
  fn into_rules(
    rules: Vec<Self>,
    effects: &mut Vec<ModuleRuleEffect>,
    loader_references: &mut LoaderReferenceMap,
  ) -> rspack_error::Result<Vec<ModuleRule>> {
    rules
      .into_iter()
      .map(|rule| rule.into_rule(effects, loader_references))
      .collect()
  }

  fn into_rule(
    self,
    effects: &mut Vec<ModuleRuleEffect>,
    loader_references: &mut LoaderReferenceMap,
  ) -> rspack_error::Result<ModuleRule> {
    let uses = self.r#use.map(|raw| match raw {
      Either::A(array) => {
        let uses = array
          .into_iter()
          .map(|rule_use| {
            let metadata = rule_use
              .metadata
              .and_then(|metadata| into_loader_metadata(&rule_use.loader, metadata));
            let use_loader = ModuleRuleUseLoader::from(ModuleRuleUseLoaderInner {
              loader: rule_use.loader,
              options: rule_use.options,
              ident: rule_use
                .ident
                .filter(|ident| !ident.is_empty())
                .map(Into::into),
              metadata,
            });
            if let Some(ident) = use_loader.reference_ident() {
              if use_loader.options.is_some() || use_loader.metadata.is_some() {
                loader_references.insert(ident, use_loader.clone());
              } else {
                loader_references.remove(ident.as_str());
              }
            }
            use_loader
          })
          .collect::<Vec<_>>();
        Ok::<ModuleRuleUse, rspack_error::Error>(ModuleRuleUse::Array(uses))
      }
      Either::B(tsfn) => Ok::<ModuleRuleUse, rspack_error::Error>(ModuleRuleUse::Func(Box::new(
        move |ctx: FuncUseCtx| {
          let tsfn = tsfn.clone();
          Box::pin(async move {
            tsfn.call_with_sync(ctx.into()).await.map(|uses| {
              uses
                .into_iter()
                .map(|rule_use| {
                  let metadata = rule_use
                    .metadata
                    .and_then(|metadata| into_loader_metadata(&rule_use.loader, metadata));
                  ModuleRuleUseLoader::new(rule_use.loader, rule_use.options, metadata)
                })
                .collect::<Vec<_>>()
            })
          })
        },
      ))),
    });

    let module_type = self.r#type.map(|t| (&*t).into());

    let description_data = self
      .description_data
      .map(|data| {
        data
          .into_iter()
          .map(|(k, v)| Ok((k, v.try_into()?)))
          .collect::<rspack_error::Result<DescriptionData>>()
      })
      .transpose()?;

    let with = self
      .with
      .map(|data| {
        data
          .into_iter()
          .map(|(k, v)| Ok((k, v.try_into()?)))
          .collect::<rspack_error::Result<DescriptionData>>()
      })
      .transpose()?;

    let enforce = self
      .enforce
      .map(|enforce| match &*enforce {
        "pre" => Ok(ModuleRuleEnforce::Pre),
        "post" => Ok(ModuleRuleEnforce::Post),
        _ => Err(error!(
          "Unsupported Rule.enforce type, supported: 'pre' | 'post' | undefined"
        )),
      })
      .transpose()?
      .unwrap_or_default();

    let effect = ModuleRuleEffect {
      r#use: uses.transpose()?.unwrap_or_default(),
      r#type: module_type,
      layer: self.layer,
      parser: self.parser.map(|raw| raw.into()),
      generator: self.generator.map(|raw| raw.into()),
      resolve: self.resolve.map(|raw| raw.try_into()).transpose()?,
      side_effects: self.side_effects,
      enforce,
      extract_source_map: self.extract_source_map,
    }
    .push(effects);
    let one_of = self
      .one_of
      .map(|rules| Self::into_rules(rules, effects, loader_references))
      .transpose()?;
    let rules = self
      .rules
      .map(|rules| Self::into_rules(rules, effects, loader_references))
      .transpose()?;

    Ok(ModuleRule {
      r#as: self.r#as.map(Into::into),
      matcher: ModuleRuleMatcher {
        rspack_resource: self.rspack_resource.map(|raw| raw.try_into()).transpose()?,
        test: self.test.map(|raw| raw.try_into()).transpose()?,
        include: self.include.map(|raw| raw.try_into()).transpose()?,
        exclude: self.exclude.map(|raw| raw.try_into()).transpose()?,
        resource_query: self.resource_query.map(|raw| raw.try_into()).transpose()?,
        resource_fragment: self
          .resource_fragment
          .map(|raw| raw.try_into())
          .transpose()?,
        resource: self.resource.map(|raw| raw.try_into()).transpose()?,
        description_data,
        with,
        issuer: self.issuer.map(|raw| raw.try_into()).transpose()?,
        issuer_layer: self.issuer_layer.map(|raw| raw.try_into()).transpose()?,
        dependency: self.dependency.map(|raw| raw.try_into()).transpose()?,
        phase: self.phase.map(|raw| raw.try_into()).transpose()?,
        scheme: self.scheme.map(|raw| raw.try_into()).transpose()?,
        mimetype: self.mimetype.map(|raw| raw.try_into()).transpose()?,
      },
      one_of,
      rules,
      effect,
    })
  }
}

impl TryFrom<RawModuleOptions> for ModuleOptions {
  type Error = rspack_error::Error;

  fn try_from(value: RawModuleOptions) -> rspack_error::Result<Self> {
    let mut effects = Vec::with_capacity(value.rules.len());
    let mut loader_references = LoaderReferenceMap::default();
    let rules = RawModuleRule::into_rules(value.rules, &mut effects, &mut loader_references)?;
    Ok(ModuleOptions {
      options_store: Default::default(),
      rules,
      effects,
      loader_references,
      parser: value
        .parser
        .map(|x| {
          x.into_iter()
            .map(|(k, v)| Ok((k, v.into())))
            .collect::<std::result::Result<ParserOptionsMap, rspack_error::Error>>()
        })
        .transpose()?,
      generator: value
        .generator
        .map(|x| {
          x.into_iter()
            .map(|(k, v)| Ok((k, v.into())))
            .collect::<std::result::Result<GeneratorOptionsMap, rspack_error::Error>>()
        })
        .transpose()?,
      no_parse: value
        .no_parse
        .map(|x| RawModuleNoParseRulesWrapper(x).into()),
    })
  }
}

type RawModuleNoParseRule = Either3<String, RspackRegex, ThreadsafeFunction<String, Option<bool>>>;
type RawModuleNoParseRules = Either<RawModuleNoParseRule, Vec<RawModuleNoParseRule>>;

struct RawModuleNoParseRuleWrapper(RawModuleNoParseRule);

struct RawModuleNoParseRulesWrapper(RawModuleNoParseRules);

fn js_func_to_no_parse_test_func(
  v: ThreadsafeFunction<String, Option<bool>>,
) -> ModuleNoParseTestFn {
  Box::new(move |s| {
    let v = v.clone();
    Box::pin(async move { v.call_with_sync(s).await.map(|v| v.unwrap_or_default()) })
  })
}

impl From<RawModuleNoParseRuleWrapper> for ModuleNoParseRule {
  fn from(x: RawModuleNoParseRuleWrapper) -> Self {
    match x.0 {
      Either3::A(v) => Self::AbsPathPrefix(v),
      Either3::B(v) => Self::Regexp(v),
      Either3::C(v) => Self::TestFn(js_func_to_no_parse_test_func(v)),
    }
  }
}

impl From<RawModuleNoParseRulesWrapper> for ModuleNoParseRules {
  fn from(x: RawModuleNoParseRulesWrapper) -> Self {
    match x.0 {
      Either::A(v) => Self::Rule(RawModuleNoParseRuleWrapper(v).into()),
      Either::B(v) => Self::Rules(
        v.into_iter()
          .map(|r| RawModuleNoParseRuleWrapper(r).into())
          .collect(),
      ),
    }
  }
}
