mod plugin;

pub use plugin::PreactRefreshLoaderPlugin;
use rspack_core::RunnerContext;
use rspack_error::Result;
use rspack_loader_runner::{Loader, LoaderContext, LoaderRequest};

pub struct PreactRefreshLoader {
  request: LoaderRequest,
}

impl Default for PreactRefreshLoader {
  fn default() -> Self {
    Self::new(PREACT_REFRESH_LOADER_REQUEST)
  }
}

impl PreactRefreshLoader {
  pub fn new(request: &str) -> Self {
    Self {
      request: LoaderRequest::builtin(request),
    }
  }
}

#[async_trait::async_trait]
impl Loader<RunnerContext> for PreactRefreshLoader {
  fn request(&self) -> &LoaderRequest {
    &self.request
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    let mut source = content.try_into_string()?;
    source += "\n";
    source += include_str!("runtime.js");
    let sm = loader_context.take_source_map();
    let additional_data = loader_context.take_additional_data();
    loader_context.finish_with((source, sm, additional_data));
    Ok(())
  }
}

pub const PREACT_REFRESH_LOADER_REQUEST: &str = "builtin:preact-refresh-loader";
