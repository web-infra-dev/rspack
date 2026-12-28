#![feature(deref_patterns)]

mod collect_ts_info;
mod isolated_dts;
#[cfg(all(
  feature = "plugin",
  not(target_family = "wasm"),
  target_endian = "little"
))]
mod next;
mod options;
mod plugin;
mod rsc_transforms;
mod transformer;

use std::{cell::RefCell, default::Default, rc::Rc, sync::Arc};

use isolated_dts::{handle_isolated_dts_diagnostics, set_build_info};
#[cfg(all(
  feature = "plugin",
  not(target_family = "wasm"),
  target_endian = "little"
))]
pub use next::SwcNextLoader;
use options::SwcCompilerOptionsWithAdditional;
pub use options::SwcLoaderJsOptions;
pub use plugin::SwcLoaderPlugin;
use rspack_core::{
  COLLECTED_TYPESCRIPT_INFO_PARSE_META_KEY, Mode, Module, RscMeta, RunnerContext,
  rspack_sources::SourceMap,
};
use rspack_error::{Diagnostic, Error, Result, SerdeResultToRspackResultExt};
use rspack_hash::RspackHasher;
use rspack_javascript_compiler::{JavaScriptCompiler, TransformOutput};
use rspack_loader_runner::{Loader, LoaderContext, LoaderRequest};
use rspack_paths::{Utf8Path as Path, Utf8PathExt};
pub use rspack_workspace::rspack_swc_core_version;
use swc_config::{merge::Merge, types::MergingOption};
use swc_core::{
  base::config::{InputSourceMap, Options as SwcOptions, TransformConfig},
  common::{FileName, SyntaxContext, comments::SingleThreadedComments},
  ecma::ast::{EsVersion, noop_pass},
};

use crate::{
  collect_ts_info::collect_typescript_info,
  rsc_transforms::{RscTransformOptions, rsc_transform, to_server_entry},
};

#[derive(Debug)]
pub struct SwcLoader {
  request: LoaderRequest,
  options_with_additional: Arc<SwcCompilerOptionsWithAdditional>,
}

struct SwcInput {
  filename: Arc<FileName>,
  options: SwcOptions,
  source: String,
  source_map: Option<SourceMap>,
}

impl SwcLoader {
  pub fn new(request: &str, raw_options: &str) -> Result<Self, serde_json::Error> {
    Ok(Self {
      request: LoaderRequest::builtin(request),
      options_with_additional: Arc::new(raw_options.try_into()?),
    })
  }

  fn prepare_input(
    &self,
    loader_context: &mut LoaderContext<RunnerContext>,
  ) -> Result<Option<SwcInput>> {
    loader_context
      .context
      .module
      .build_result_mut()
      .build_info_mut()
      .isolated_dts = None;
    let Some(content) = loader_context.take_content() else {
      return Ok(None);
    };
    let resource_path = loader_context.resource_path().unwrap_or(Path::new(""));
    let filename = Arc::new(FileName::Real(resource_path.as_std_path().to_owned()));
    let source_map_kind = loader_context.context.source_map_kind;
    let mut swc_options = {
      let mut swc_options = self.options_with_additional.swc_options.clone();
      if let Some(resource_specific_jsc) = self
        .options_with_additional
        .parse_resource_specific_jsc(resource_path)
        .to_rspack_result_with_detail(
          self.options_with_additional.raw_options(),
          "failed to parse builtin:swc-loader options",
        )?
      {
        swc_options.config.jsc = resource_specific_jsc;
      }

      if swc_options.config.jsc.transform.as_ref().is_some() {
        let mut transform = TransformConfig::default();
        transform.react.development =
          Some(Mode::is_development(&loader_context.context.options().mode));
        swc_options
          .config
          .jsc
          .transform
          .merge(MergingOption::from(Some(transform)));
      }

      swc_options.filename = resource_path.as_str().to_string();
      swc_options.source_file_name = Some(resource_path.as_str().to_string());

      if swc_options.config.jsc.target.is_some() && swc_options.config.env.is_some() {
        loader_context.emit_diagnostic(
          Diagnostic::warn(
            SWC_LOADER_REQUEST.to_string(),
            "`env` and `jsc.target` cannot be set together. Remove one of them.".into(),
          )
          .with_title(SWC_LOADER_REQUEST),
        );
      }

      #[cfg(feature = "plugin")]
      {
        swc_options.runtime_options =
          swc_options
            .runtime_options
            .plugin_runtime(std::sync::Arc::new(
              rspack_util::swc::runtime::WasmtimeRuntime,
            ));
      }

      swc_options
    };
    let upstream_source_map = if source_map_kind.enabled() {
      loader_context.take_source_map()
    } else {
      swc_options.config.input_source_map = Some(InputSourceMap::Bool(false));
      None
    };

    Ok(Some(SwcInput {
      filename,
      options: swc_options,
      source: content.into_string_lossy(),
      source_map: upstream_source_map,
    }))
  }

  fn transform_input(
    &self,
    loader_context: &mut LoaderContext<RunnerContext>,
    SwcInput {
      filename,
      options: swc_options,
      source,
      source_map: upstream_source_map,
    }: SwcInput,
  ) -> Result<()> {
    let source_map_kind = loader_context.context.source_map_kind;
    let javascript_compiler = JavaScriptCompiler::new();
    let comments = Rc::new(SingleThreadedComments::default());
    let is_typescript =
      matches!(swc_options.config.jsc.syntax, Some(syntax) if syntax.typescript());
    let isolated_dts_context = (is_typescript
      && swc_options
        .config
        .jsc
        .experimental
        .emit_isolated_dts
        .into_bool())
    .then(|| {
      (
        swc_options.config.jsc.target.unwrap_or(EsVersion::EsNext),
        filename.clone(),
        comments.clone(),
      )
    });
    let mut isolated_dts = Ok(None);
    let mut collected_ts_info = None;
    let rsc_meta: RefCell<Option<RscMeta>> = Default::default();

    let TransformOutput {
      code,
      mut map,
      diagnostics,
    } = javascript_compiler.transform_with_input_source_map(
      source,
      Some(filename.clone()),
      comments.clone(),
      swc_options,
      Some(source_map_kind),
      upstream_source_map,
      |program, unresolved_mark| {
        if !is_typescript {
          return;
        }

        if let Some((target, dts_filename, dts_comments)) = &isolated_dts_context {
          isolated_dts = javascript_compiler
            .emit_isolated_dts(
              program,
              dts_filename.clone(),
              unresolved_mark,
              *target,
              dts_comments,
            )
            .map(Some);
        }

        let Some(options) = &self.options_with_additional.collect_typescript_info else {
          return;
        };
        collected_ts_info = Some(collect_typescript_info(
          program,
          SyntaxContext::empty().apply_mark(unresolved_mark),
          options,
        ));
      },
      |_| {
        (
          if self
            .options_with_additional
            .rspack_experiments
            .react_server_components
            .enabled
          {
            let module = &loader_context.context.module;
            let is_react_server_layer = module
              .get_layer()
              .is_some_and(|layer| layer == "react-server-components");

            // Avoid transforming the redirected server entry module to prevent duplicate RSC metadata generation.
            let server_entry_proxy = loader_context
              .resource_query()
              .is_some_and(|q| q.contains("rsc-server-entry-proxy=true"));

            // Match the RSC manifest resource key from get_module_resource: path + query.
            let resource_path = loader_context.resource_path().unwrap_or(Path::new(""));
            let module_resource = match loader_context.resource_query() {
              Some(query) => format!("{resource_path}{query}"),
              None => resource_path.to_string(),
            };

            let disable_client_api_checks = self
              .options_with_additional
              .rspack_experiments
              .react_server_components
              .disable_client_api_checks;

            swc_core::common::pass::Either::Left(rsc_transform(
              filename,
              resource_path.to_string(),
              module_resource,
              comments,
              &rsc_meta,
              RscTransformOptions {
                is_react_server_layer,
                enable_server_entry: !server_entry_proxy,
                disable_client_api_checks,
                is_development: Mode::is_development(&loader_context.context.options().mode),
                hash_salt: String::new(),
              },
            ))
          } else {
            swc_core::common::pass::Either::Right(noop_pass())
          },
          transformer::transform(
            &self.options_with_additional.transform_import,
            &self.options_with_additional.rspack_experiments,
          ),
        )
      },
    )?;

    for diagnostic in diagnostics {
      loader_context.emit_diagnostic(
        Diagnostic::from(Error::warning(format!("\n{}", diagnostic.trim_end())))
          .with_title(SWC_LOADER_REQUEST),
      );
    }

    if let Some(isolated_dts) = isolated_dts? {
      handle_isolated_dts_diagnostics(isolated_dts.diagnostics)?;

      let compiler_options = loader_context.context.options().clone();
      set_build_info(
        loader_context
          .context
          .module
          .build_result_mut()
          .build_info_mut(),
        loader_context.resource_data.path().unwrap_or(Path::new("")),
        compiler_options.context.as_path(),
        isolated_dts.code,
        isolated_dts.references,
      );
    }

    if let Some(rsc) = rsc_meta.borrow_mut().take() {
      let module = &mut loader_context.context.module;
      module.build_result_mut().build_info_mut().rsc = Some(Box::new(rsc));
      if let Some(code) = to_server_entry(module)? {
        loader_context.finish_with(code);
        return Ok(());
      }
    }

    if let Some(collected_ts_info) = collected_ts_info {
      loader_context.parse_meta.insert(
        COLLECTED_TYPESCRIPT_INFO_PARSE_META_KEY.to_string(),
        Box::new(collected_ts_info),
      );
    }

    // When compiling target modules, SWC retrieves the source map via sourceMapUrl.
    // The sources paths in the source map are relative to the target module. We need to resolve these paths
    // to absolute paths using the resource path to avoid incorrect project path references.
    if let (Some(map), Some(resource_dir)) = (
      map.as_mut(),
      loader_context.resource_path().and_then(Path::parent),
    ) && map
      .sources()
      .iter()
      .any(|source| Path::new(source.as_str()).is_relative())
    {
      map.set_sources(
        map
          .sources()
          .iter()
          .map(|source| {
            let source_path = Path::new(source.as_str());
            if source_path.is_relative() {
              source_path
                .absolutize_with(resource_dir)
                .into_owned()
                .into_string()
                .into()
            } else {
              source.clone()
            }
          })
          .collect::<Vec<_>>(),
      );
    }

    // Earlier loaders may collect metadata (for example, feature flags) for later loaders
    // and plugins. SWC does not consume it, but must preserve it across the transform.
    // This matches swc-loader >= 0.2.7; see the metadata passthrough fixes:
    // https://github.com/swc-project/pkgs/pull/121
    // https://github.com/web-infra-dev/rspack/pull/13661 (fixes #13654).
    let additional_data = loader_context.take_additional_data();
    loader_context.finish_with((code, map, additional_data));

    Ok(())
  }

  fn run_with(
    &self,
    loader_context: &mut LoaderContext<RunnerContext>,
    prepare: impl FnOnce(&mut LoaderContext<RunnerContext>, SwcInput) -> Result<SwcInput>,
  ) -> Result<()> {
    on_swc_stack(|| {
      let Some(input) = self.prepare_input(loader_context)? else {
        return Ok(());
      };
      let input = prepare(loader_context, input)?;
      self.transform_input(loader_context, input)
    })
  }
}

pub const SWC_LOADER_REQUEST: &str = "builtin:swc-loader";
pub const SWC_NEXT_LOADER_REQUEST: &str = "builtin:swc-next-loader";

fn on_swc_stack<T>(run: impl FnOnce() -> T) -> T {
  #[cfg(all(debug_assertions, not(target_family = "wasm")))]
  {
    stacker::maybe_grow(2 * 1024 * 1024, 4 * 1024 * 1024, run)
  }
  #[cfg(any(not(debug_assertions), target_family = "wasm"))]
  run()
}

#[async_trait::async_trait]
impl Loader<RunnerContext> for SwcLoader {
  fn request(&self) -> &LoaderRequest {
    &self.request
  }

  fn etag(&self, context: &RunnerContext, hasher: &mut RspackHasher) {
    rspack_hash::rspack_hash_object!(hasher, {
      "source_map_kind" => context.source_map_kind.bits(),
    });
  }

  #[tracing::instrument("loader:builtin-swc", skip_all, fields(
    perfetto.track_name = "loader:builtin-swc",
    perfetto.process_name = "Loader Analysis",
    resource =loader_context.resource(),
  ))]
  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    self.run_with(loader_context, |_, input| Ok(input))
  }
}
