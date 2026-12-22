use std::collections::BTreeMap;

use serde::Deserialize;
use swc_next::{
  BoolOr,
  js::{
    CommentsOption, JsTransformApiOptions,
    generator::JsGeneratorConfig,
    parser::JsParserConfig,
    transformer::{
      JsAssumptions, JsDecoratorConfig, JsDecoratorVersion, JsDynamicImport, JsFeature, JsModule,
      JsModuleConfig, JsModuleInterop, JsModuleType, JsPolyfillConfig, JsPolyfillMode,
      JsReactRefreshConfig, JsTarget, JsTransformerConfig, JsTypeScriptConfig, JsxConfig,
      JsxRuntime,
    },
  },
};
use swc_next_ecma_ast::{DUMMY_SP, Diagnostic};
use swc_next_ecma_transformer_v1::{
  TransformerOptions,
  decorators::{DecoratorOptions, DecoratorVersion},
  env::{Engine, EnvConfig, EnvOptions, EsVersion, Target, Version},
  es2022::ClassFieldsUseSetOptions,
  jsx::{JsxOptions, JsxRuntime as V1JsxRuntime, ReactRefreshOptions},
  module::{ImportInterop, ModuleOptions, ModuleType},
  polyfill::{PolyfillConfig, PolyfillMode, PolyfillOptions},
  typescript::{JsxImportOptions, TsImportExportAssignConfig, TypeScriptOptions},
};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SwcNextLoaderOptions {
  /// JS plugin specifiers resolved via Rspack's loader resolver.
  #[serde(default, alias = "plugin")]
  pub plugins: Vec<String>,
  pub filename: Option<String>,
  pub source_map: Option<bool>,
  pub comments: Option<CommentsOption>,
  pub parser: Option<JsParserConfig>,
  pub transformer: Option<JsTransformerConfig>,
  pub generator: Option<JsGeneratorConfig>,
}

impl SwcNextLoaderOptions {
  pub fn to_api_options(&self, filename: String, source_map: bool) -> JsTransformApiOptions {
    JsTransformApiOptions {
      filename: Some(self.filename.clone().unwrap_or(filename)),
      source_map: Some(self.source_map.unwrap_or(source_map)),
      comments: self.comments,
      parser: self.parser,
      transformer: self.transformer.clone(),
      generator: self.generator,
    }
  }
}

fn enabled_options<T: Default, U: From<T>>(options: Option<BoolOr<T>>) -> Option<U> {
  match options {
    None | Some(BoolOr::Bool(false)) => None,
    Some(BoolOr::Bool(true)) => Some(T::default().into()),
    Some(BoolOr::Options(options)) => Some(options.into()),
  }
}

fn target_diagnostic(error: swc_next_ecma_transformer_v1::env::TargetError) -> Diagnostic {
  let mut diagnostic = Diagnostic::error("Invalid transformer target", DUMMY_SP);
  diagnostic.help = Some(error.to_string().into());
  diagnostic
}

fn to_v1_target(target: &JsTarget) -> Result<Target, Diagnostic> {
  match target {
    JsTarget::Query(query) => {
      if matches!(query.as_str(), "es3" | "es5") {
        let mut diagnostic = Diagnostic::error("Unsupported transformer target", DUMMY_SP);
        diagnostic.help = Some(
          format!(
            "Unsupported ES edition `{query}`; supported editions are es2015–es2026 and esnext"
          )
          .into(),
        );
        return Err(diagnostic);
      }
      if let Ok(version) = query.parse::<EsVersion>() {
        Ok(Target::EsVersion(version))
      } else {
        Ok(Target::Browserslist(vec![query.clone()]))
      }
    }
    JsTarget::Queries(queries) => Ok(Target::Browserslist(queries.clone())),
    JsTarget::Engines(engines) => {
      let mut parsed = BTreeMap::new();
      for (name, version) in engines {
        let engine: Engine = name.parse().map_err(target_diagnostic)?;
        parsed.insert(engine, version.clone());
      }
      Ok(Target::Engines(parsed))
    }
  }
}

fn resolve_env(
  target: Option<&JsTarget>,
  features: Option<&BTreeMap<JsFeature, bool>>,
) -> Result<EnvOptions, Diagnostic> {
  let mut env = if let Some(target) = target {
    let target = to_v1_target(target)?;
    EnvConfig {
      target: Some(target),
      ..Default::default()
    }
    .to_env_options()
    .map_err(target_diagnostic)?
  } else {
    EnvOptions::default()
  };

  if let Some(features) = features {
    for (&feature, &enabled) in features {
      match feature {
        JsFeature::ExponentiationOperator => env.es2016.exponentiation = enabled,
        JsFeature::AsyncToGenerator => {
          env.es2017.async_to_generator = enabled.then(Default::default);
        }
        JsFeature::AsyncGeneratorFunctions => {
          env.es2017.async_generator_functions = enabled.then(Default::default);
        }
        JsFeature::ObjectRestSpread => {
          env.es2018.object_rest_spread = enabled.then(Default::default);
        }
        JsFeature::OptionalCatchBinding => env.es2019.optional_catch_binding = enabled,
        JsFeature::ExportNamespaceFrom => env.es2020.export_namespace_from = enabled,
        JsFeature::NullishCoalescingOperator => {
          env.es2020.nullish_coalescing = enabled.then(Default::default);
        }
        JsFeature::OptionalChaining => {
          env.es2020.optional_chaining = enabled.then(Default::default);
        }
        JsFeature::LogicalAssignmentOperators => env.es2021.logical_assignments = enabled,
        JsFeature::ClassStaticBlock => env.es2022.static_blocks = enabled,
        JsFeature::ClassProperties => {
          env.es2022.class_properties = enabled.then(Default::default);
        }
        JsFeature::PrivatePropertyInObject => env.es2022.private_in_object = enabled,
        JsFeature::DotallRegex => env.regexp.dot_all_regex = enabled,
        JsFeature::StickyRegex => env.regexp.sticky_regex = enabled,
        JsFeature::UnicodeRegex => env.regexp.unicode_regex = enabled,
        JsFeature::UnicodeSetsRegex => env.regexp.unicode_sets_regex = enabled,
      }
    }
  }

  Ok(env)
}

fn polyfill_diagnostic(error: swc_next_ecma_transformer_v1::env::TargetError) -> Diagnostic {
  let mut diagnostic = Diagnostic::error("Invalid polyfill configuration", DUMMY_SP);
  diagnostic.help = Some(error.to_string().into());
  diagnostic
}

fn resolve_polyfill(
  polyfill: Option<BoolOr<JsPolyfillConfig>>,
  default_target: Option<&JsTarget>,
) -> Result<Option<PolyfillOptions>, Diagnostic> {
  let config = match polyfill {
    None | Some(BoolOr::Bool(false)) => return Ok(None),
    Some(BoolOr::Bool(true)) => {
      let mut diagnostic = Diagnostic::error("Invalid polyfill configuration", DUMMY_SP);
      diagnostic.help =
        Some("`polyfill` must be `false` or an object specifying `mode` and `coreJs`".into());
      return Err(diagnostic);
    }
    Some(BoolOr::Options(config)) => config,
  };

  let corejs: Version = config.core_js.parse().map_err(polyfill_diagnostic)?;
  let target = config.target.as_ref().map(to_v1_target).transpose()?;
  let default_target = default_target.map(to_v1_target).transpose()?;
  let mode = match config.mode {
    JsPolyfillMode::EntryGlobal => PolyfillMode::Entry,
    JsPolyfillMode::UsageGlobal => PolyfillMode::Usage,
  };

  PolyfillConfig {
    mode,
    corejs,
    target,
    proposals: config.proposals.unwrap_or(false),
    modules: config.modules.unwrap_or_default(),
  }
  .to_polyfill_options(default_target.as_ref())
  .map(Some)
  .map_err(polyfill_diagnostic)
}

fn apply_assumptions(env: &mut EnvOptions, assumptions: JsAssumptions) {
  let ignore_function_length = assumptions.ignore_function_length.unwrap_or(false);
  if let Some(opts) = &mut env.es2017.async_to_generator {
    opts.ignore_function_length = ignore_function_length;
  }
  if let Some(opts) = &mut env.es2017.async_generator_functions {
    opts.ignore_function_length = ignore_function_length;
  }

  if let Some(opts) = &mut env.es2018.object_rest_spread {
    opts.no_symbol = assumptions.object_rest_no_symbols.unwrap_or(false);
    opts.set_property = assumptions.set_spread_properties.unwrap_or(false);
    opts.pure_getters = assumptions.pure_getters.unwrap_or(false);
  }

  if let Some(opts) = &mut env.es2020.nullish_coalescing {
    opts.no_document_all = assumptions.no_document_all.unwrap_or(false);
  }
  if let Some(opts) = &mut env.es2020.optional_chaining {
    opts.no_document_all = assumptions.no_document_all.unwrap_or(false);
    opts.pure_getter = assumptions.pure_getters.unwrap_or(false);
  }

  let set_public_fields = assumptions.set_public_class_fields.unwrap_or(false);
  let pure_getters = assumptions.pure_getters.unwrap_or(false);
  if set_public_fields {
    env.es2022.class_fields_use_set = Some(ClassFieldsUseSetOptions { pure_getters });
  }
  if let Some(opts) = &mut env.es2022.class_properties {
    opts.private_as_properties = assumptions.private_fields_as_properties.unwrap_or(false);
    opts.set_public_fields = set_public_fields;
    opts.constant_super = assumptions.constant_super.unwrap_or(false);
    opts.no_document_all = assumptions.no_document_all.unwrap_or(false);
    opts.pure_getter = pure_getters;
  }
}

fn to_module_type(module_type: JsModuleType) -> ModuleType {
  match module_type {
    JsModuleType::Preserve => ModuleType::Preserve,
    JsModuleType::CommonJs => ModuleType::CommonJs,
    JsModuleType::Amd => ModuleType::Amd,
    JsModuleType::Umd => ModuleType::Umd,
    JsModuleType::SystemJs => ModuleType::SystemJs,
  }
}

fn to_import_interop(interop: Option<JsModuleInterop>) -> ImportInterop {
  match interop.unwrap_or_default() {
    JsModuleInterop::Babel => ImportInterop::Swc,
    JsModuleInterop::Node => ImportInterop::Node,
    JsModuleInterop::None => ImportInterop::None,
  }
}

fn to_module_options(options: JsModule) -> ModuleOptions {
  match options {
    JsModule::Type(r#type) => ModuleOptions {
      r#type: to_module_type(r#type),
      ..Default::default()
    },
    JsModule::Config(JsModuleConfig::Preserve(_)) => ModuleOptions {
      r#type: ModuleType::Preserve,
      ..Default::default()
    },
    JsModule::Config(JsModuleConfig::CommonJs(config)) => ModuleOptions {
      r#type: ModuleType::CommonJs,
      import_interop: to_import_interop(config.interop),
      ignore_dynamic: matches!(config.dynamic_import, Some(JsDynamicImport::Preserve)),
    },
    JsModule::Config(JsModuleConfig::Amd(config)) => ModuleOptions {
      r#type: ModuleType::Amd,
      import_interop: to_import_interop(config.interop),
      ignore_dynamic: matches!(config.dynamic_import, Some(JsDynamicImport::Preserve)),
    },
    JsModule::Config(JsModuleConfig::Umd(config)) => ModuleOptions {
      r#type: ModuleType::Umd,
      import_interop: to_import_interop(config.interop),
      ..Default::default()
    },
    JsModule::Config(JsModuleConfig::SystemJs(_)) => ModuleOptions {
      r#type: ModuleType::SystemJs,
      ..Default::default()
    },
  }
}

fn to_ts_options(options: JsTypeScriptConfig) -> TypeScriptOptions {
  TypeScriptOptions {
    verbatim_module_syntax: options.verbatim_module_syntax.unwrap_or(false),
    jsx: JsxImportOptions {
      pragma: options.jsx_pragma,
      pragma_frag: options.jsx_pragma_frag,
    },
    ..Default::default()
  }
}

fn to_jsx_options(options: JsxConfig) -> JsxOptions {
  JsxOptions {
    runtime: Some(match options.runtime.unwrap_or_default() {
      JsxRuntime::Classic => V1JsxRuntime::Classic,
      JsxRuntime::Automatic => V1JsxRuntime::Automatic,
    }),
    development: Some(options.development.unwrap_or(false)),
    source_self: Some(options.source_self.unwrap_or(false)),
    pure: options.pure,
    display_name: Some(options.display_name.unwrap_or(false)),
    import_source: options.import_source,
    pragma: options.pragma,
    pragma_frag: options.pragma_frag,
    throw_if_namespace: Some(options.throw_if_namespace.unwrap_or(true)),
    refresh: match options.refresh {
      None | Some(BoolOr::Bool(false)) => None,
      Some(BoolOr::Bool(true)) => Some(ReactRefreshOptions::default()),
      Some(BoolOr::Options(refresh)) => Some(to_react_refresh_options(refresh)),
    },
    ..Default::default()
  }
}

fn to_react_refresh_options(options: JsReactRefreshConfig) -> ReactRefreshOptions {
  let defaults = ReactRefreshOptions::default();
  ReactRefreshOptions {
    refresh_reg: options.refresh_reg.unwrap_or(defaults.refresh_reg),
    refresh_sig: options.refresh_sig.unwrap_or(defaults.refresh_sig),
    emit_full_signatures: options
      .emit_full_signatures
      .unwrap_or(defaults.emit_full_signatures),
  }
}

fn to_decorator_options(options: JsDecoratorConfig) -> DecoratorOptions {
  DecoratorOptions {
    version: match options.version.unwrap_or_default() {
      JsDecoratorVersion::V2023_11 => DecoratorVersion::V2023_11,
      JsDecoratorVersion::Legacy => DecoratorVersion::Legacy,
    },
    metadata: options.metadata.unwrap_or(false),
  }
}

pub(crate) fn to_v1_transformer_options(
  config: JsTransformerConfig,
  filename: Option<String>,
) -> Result<TransformerOptions, Diagnostic> {
  let mut env = resolve_env(config.target.as_ref(), config.features.as_ref())?;
  let assumptions = config.assumptions.unwrap_or_default();
  apply_assumptions(&mut env, assumptions);

  let jsx = match config.jsx {
    None | Some(BoolOr::Bool(false)) => None,
    Some(BoolOr::Bool(true)) => Some(to_jsx_options(JsxConfig::default())),
    Some(BoolOr::Options(opts)) => Some(to_jsx_options(opts)),
  };
  let module = config.module.map(to_module_options).unwrap_or_default();

  let set_public_fields = assumptions.set_public_class_fields.unwrap_or(false);
  let native_class_properties = !set_public_fields && env.es2022.class_properties.is_none();

  let mut typescript = match config.typescript {
    None | Some(BoolOr::Bool(false)) => None,
    Some(BoolOr::Bool(true)) => Some(to_ts_options(JsTypeScriptConfig::default())),
    Some(BoolOr::Options(opts)) => Some(to_ts_options(opts)),
  };
  if let Some(ts) = &mut typescript {
    ts.native_class_properties = native_class_properties;
    ts.import_export_assign_config = match module.r#type {
      ModuleType::Preserve => TsImportExportAssignConfig::EsNext,
      ModuleType::CommonJs | ModuleType::Amd | ModuleType::Umd | ModuleType::SystemJs => {
        TsImportExportAssignConfig::Preserve
      }
    };
  }

  let decorators = match config.decorators {
    None | Some(BoolOr::Bool(false)) => None,
    Some(BoolOr::Bool(true)) => Some(to_decorator_options(JsDecoratorConfig::default())),
    Some(BoolOr::Options(opts)) => Some(to_decorator_options(opts)),
  };
  if let Some(decorators) = decorators
    && decorators.metadata
    && decorators.version != DecoratorVersion::Legacy
  {
    let mut diagnostic = Diagnostic::error("Invalid decorator configuration", DUMMY_SP);
    diagnostic.help =
      Some("`decorators.metadata` requires `decorators.version` to be \"legacy\"".into());
    return Err(diagnostic);
  }

  let polyfill = resolve_polyfill(config.polyfill, config.target.as_ref())?;
  let _ = enabled_options::<JsTypeScriptConfig, TypeScriptOptions>;

  Ok(TransformerOptions {
    filename: config.filename.or(filename),
    decorators,
    env,
    jsx,
    typescript,
    module,
    polyfill,
  })
}
