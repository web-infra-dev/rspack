use std::sync::OnceLock;

use rspack_cacheable::{cacheable, cacheable_dyn, with::Skip};
use rspack_core::{RunnerContext, rspack_sources::SourceMap};
use rspack_error::{Diagnostic, Error, Result, error};
use rspack_hash::RspackHasher;
use rspack_loader_runner::{Identifier, Loader, LoaderContext};
use swc_next::js::{JsTransformApiOptions, transformer::transform_js_v1};
use swc_next_ecma_ast::Severity;

pub const SWC_NEXT_LOADER_IDENTIFIER: &str = "builtin:swc-next-loader";

#[cacheable]
#[derive(Debug)]
pub struct SwcNextLoader {
  identifier: Identifier,
  raw_options: String,
  #[cacheable(with=Skip)]
  parsed_options: OnceLock<JsTransformApiOptions>,
}

impl SwcNextLoader {
  pub fn new(raw_options: &str) -> Result<Self, serde_json::Error> {
    let parsed: JsTransformApiOptions = serde_json::from_str(raw_options)?;
    let cell = OnceLock::new();
    let _ = cell.set(parsed);
    Ok(Self {
      identifier: SWC_NEXT_LOADER_IDENTIFIER.into(),
      raw_options: raw_options.to_owned(),
      parsed_options: cell,
    })
  }

  pub fn with_identifier(mut self, identifier: Identifier) -> Self {
    assert!(identifier.starts_with(SWC_NEXT_LOADER_IDENTIFIER));
    self.identifier = identifier;
    self
  }

  fn options(&self) -> Result<&JsTransformApiOptions> {
    if let Some(opts) = self.parsed_options.get() {
      return Ok(opts);
    }
    let parsed: JsTransformApiOptions = serde_json::from_str(&self.raw_options)
      .map_err(|e| error!("failed to parse builtin:swc-next-loader options: {e}"))?;
    let _ = self.parsed_options.set(parsed);
    Ok(self.parsed_options.get().expect("just initialized"))
  }

  fn loader_impl(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let resource_path = loader_context
      .resource_path()
      .map(|p| p.as_str().to_string());
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };

    let mut options = self.options()?.clone();
    if options.filename.is_none() {
      options.filename = resource_path;
    }
    if options.source_map.is_none() {
      options.source_map = Some(loader_context.context.source_map_kind.enabled());
    }

    let source = content.into_string_lossy();
    let output = transform_js_v1::<true>(&source, options);

    let mut errors = Vec::new();
    for diag in &output.diagnostics {
      if diag.severity == Severity::Error {
        errors.push(diag.message.to_string());
      } else {
        loader_context.emit_diagnostic(
          Diagnostic::from(Error::warning(diag.message.to_string()))
            .with_title(SWC_NEXT_LOADER_IDENTIFIER),
        );
      }
    }
    if !errors.is_empty() {
      return Err(error!(
        "builtin:swc-next-loader failed:\n{}",
        errors.join("\n")
      ));
    }

    let map = output
      .map
      .map(SourceMap::from_json)
      .transpose()
      .map_err(|e| error!("builtin:swc-next-loader invalid sourcemap: {e}"))?;

    let additional_data = loader_context.take_additional_data();
    loader_context.finish_with((output.code, map, additional_data));
    Ok(())
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Loader<RunnerContext> for SwcNextLoader {
  fn identifier(&self) -> Identifier {
    self.identifier
  }

  fn etag(&self, context: &RunnerContext, hasher: &mut RspackHasher) {
    rspack_hash::rspack_hash_object!(hasher, {
      "source_map_kind" => context.source_map_kind.bits(),
    });
  }

  #[tracing::instrument("loader:builtin-swc-next", skip_all, fields(
    perfetto.track_name = "loader:builtin-swc-next",
    perfetto.process_name = "Loader Analysis",
    resource = loader_context.resource(),
  ))]
  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    self.loader_impl(loader_context)
  }
}
