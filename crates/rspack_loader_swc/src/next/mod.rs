#[cfg(unix)]
mod cache;
mod plugins;
mod runtime;

use rspack_core::RunnerContext;
use rspack_error::Result;
use rspack_hash::RspackHasher;
use rspack_loader_runner::{Loader, LoaderContext, LoaderRequest};

use crate::{SwcInput, SwcLoader};

#[derive(Debug)]
pub struct SwcNextLoader {
  swc: SwcLoader,
  plugins: plugins::PluginLoader,
}

impl SwcNextLoader {
  pub fn new(request: &str, raw_options: &str) -> Result<Self, serde_json::Error> {
    Ok(Self {
      swc: SwcLoader::new(request, raw_options)?,
      plugins: Default::default(),
    })
  }
}

#[async_trait::async_trait]
impl Loader<RunnerContext> for SwcNextLoader {
  fn request(&self) -> &LoaderRequest {
    self.swc.request()
  }

  fn etag(&self, context: &RunnerContext, hasher: &mut RspackHasher) {
    self.swc.etag(context, hasher);
  }

  #[tracing::instrument("loader:builtin-swc-next", skip_all, fields(
    perfetto.track_name = "loader:builtin-swc-next",
    perfetto.process_name = "Loader Analysis",
    resource = loader_context.resource(),
  ))]
  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    self.swc.run_with(loader_context, |context, mut input| {
      let (source, source_map) = self.plugins.transform(
        context,
        &mut input.options,
        &input.filename,
        input.source,
        input.source_map,
      )?;
      Ok(SwcInput {
        source,
        source_map,
        ..input
      })
    })
  }
}
