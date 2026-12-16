mod plugin;

use std::borrow::Cow;

pub use plugin::PreactRefreshLoaderPlugin;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::RunnerContext;
use rspack_error::Result;
use rspack_loader_runner::{Identifier, Loader, LoaderContext};

#[cacheable]
pub struct PreactRefreshLoader {
  request: Identifier,
}

impl Default for PreactRefreshLoader {
  fn default() -> Self {
    Self {
      request: PREACT_REFRESH_LOADER_REQUEST.into(),
    }
  }
}

impl PreactRefreshLoader {
  /// Panics:
  /// Panics if `request` passed in is not starting with `builtin:preact-refresh-loader`.
  pub fn with_request(mut self, request: Identifier) -> Self {
    assert!(request.starts_with(PREACT_REFRESH_LOADER_REQUEST));
    self.request = request;
    self
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Loader<RunnerContext> for PreactRefreshLoader {
  fn request(&self) -> Cow<'_, str> {
    Cow::Borrowed(self.request.as_str())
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
