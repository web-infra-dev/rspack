use std::sync::Arc;

use rspack_core::CompilerOptions;
use rustc_hash::FxHashSet;

#[derive(Debug)]
pub struct RstestPluginOptions {
  pub module_path_name: bool,
  pub hoist_mock_module: bool,
  pub import_meta_path_name: bool,
  pub manual_mock_root: String,
  pub preserve_new_url: Vec<String>,
  pub globals: bool,
  pub inject_import_meta_rstest_origin: bool,
  pub inject_dynamic_import_origin: Option<RstestDynamicImportOriginOptions>,
  pub update_import_mock_api: bool,
  pub update_require_mock_api: bool,
  pub inject_require_resolve_origin: Option<RstestRequireResolveOriginOptions>,
  pub inject_import_meta_resolve_origin: Option<RstestImportMetaResolveOriginOptions>,
  pub scoped_mock_side_effects: Option<RstestScopedMockSideEffectsOptions>,
}

#[derive(Debug, Default)]
pub struct RstestScopedMockSideEffectsOptions {
  /// Entry names whose runtime executes alongside every test entry (e.g. `setupFiles`).
  pub global_entries: Vec<String>,
}

#[derive(Debug, Default)]
pub struct RstestDynamicImportOriginOptions {
  /// Overrides the rewrite callee. When `None`, falls back to
  /// `output.importFunctionName`.
  pub function_name: Option<String>,
}

#[derive(Debug, Default)]
pub struct RstestRequireResolveOriginOptions {
  /// Overrides the rewrite callee. When `None`, defaults to
  /// `__rstest_require_resolve__`.
  pub function_name: Option<String>,
}

#[derive(Debug, Default)]
pub struct RstestImportMetaResolveOriginOptions {
  /// Runtime factory receiving the source path and returning its resolver.
  /// Defaults to `__rstest_import_meta_resolve__`.
  pub function_name: Option<String>,
}

/// Pre-resolved immutable configuration shared across hooks and parser plugins
/// via `Arc`, computed once in `RstestPlugin::apply`.
#[derive(Debug)]
pub(crate) struct ResolvedRstestConfig {
  pub module_path_name: bool,
  pub hoist_mock_module: bool,
  pub import_meta_path_name: bool,
  pub manual_mock_root: Arc<str>,
  /// Whether to handle global `rs` and `rstest` variables.
  /// Explicit test API bindings are also processed when globals are disabled.
  pub globals: bool,
  /// Whether to replace `import.meta.rstest` with the optional runtime resolver
  /// call carrying the source module's absolute path.
  pub inject_import_meta_rstest_origin: bool,
  /// `Some(callee)` enables dynamic import origin rewriting; `None` covers both
  /// "feature disabled" and "callee resolved to default `import`" (incompatible
  /// with native syntax — rewriting would yield a SyntaxError).
  pub dynamic_import_origin_callee: Option<Arc<str>>,
  pub update_import_mock_api: bool,
  /// Whether to emit `rstest_require_mock` calls for runtimes that provide the helper.
  pub update_require_mock_api: bool,
  pub require_resolve_origin_callee: Option<Arc<str>>,
  pub import_meta_resolve_factory: Option<Arc<str>>,
  /// `Some(global_entries)` enables entry-scoped mock side-effects preservation;
  /// `None` preserves mocked targets globally for backward compatibility.
  pub scoped_mock_side_effects: Option<FxHashSet<String>>,
}

impl ResolvedRstestConfig {
  pub(crate) fn resolve(options: &RstestPluginOptions, compiler_options: &CompilerOptions) -> Self {
    // Resolve the rewrite callee once: rstest's own `functionName` override
    // takes precedence; otherwise fall back to `output.importFunctionName`.
    // Normalize the default `"import"` to `None` since native `import()` only
    // accepts 1-2 args — appending origin would yield a SyntaxError.
    let dynamic_import_origin_callee =
      options
        .inject_dynamic_import_origin
        .as_ref()
        .and_then(|cfg| {
          let name = cfg
            .function_name
            .as_deref()
            .unwrap_or(&compiler_options.output.import_function_name);
          (name != "import").then(|| Arc::<str>::from(name))
        });

    let require_resolve_origin_callee = options.inject_require_resolve_origin.as_ref().map(|cfg| {
      Arc::<str>::from(
        cfg
          .function_name
          .as_deref()
          .unwrap_or("__rstest_require_resolve__"),
      )
    });

    let import_meta_resolve_factory =
      options
        .inject_import_meta_resolve_origin
        .as_ref()
        .map(|cfg| {
          Arc::<str>::from(
            cfg
              .function_name
              .as_deref()
              .unwrap_or("__rstest_import_meta_resolve__"),
          )
        });

    let scoped_mock_side_effects = options
      .scoped_mock_side_effects
      .as_ref()
      .map(|cfg| cfg.global_entries.iter().cloned().collect());

    Self {
      module_path_name: options.module_path_name,
      hoist_mock_module: options.hoist_mock_module,
      import_meta_path_name: options.import_meta_path_name,
      manual_mock_root: Arc::from(options.manual_mock_root.as_str()),
      globals: options.globals,
      inject_import_meta_rstest_origin: options.inject_import_meta_rstest_origin,
      dynamic_import_origin_callee,
      update_import_mock_api: options.update_import_mock_api,
      update_require_mock_api: options.update_require_mock_api,
      require_resolve_origin_callee,
      import_meta_resolve_factory,
      scoped_mock_side_effects,
    }
  }
}
