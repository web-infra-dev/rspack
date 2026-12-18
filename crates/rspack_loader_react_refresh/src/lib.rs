mod plugin;

use std::borrow::Cow;

pub use plugin::ReactRefreshLoaderPlugin;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::RunnerContext;
use rspack_error::Result;
use rspack_loader_runner::{Identifier, Loader, LoaderContext};

#[cacheable]
pub struct ReactRefreshLoader {
  request: Identifier,
}

impl Default for ReactRefreshLoader {
  fn default() -> Self {
    Self {
      request: REACT_REFRESH_LOADER_REQUEST.into(),
    }
  }
}

impl ReactRefreshLoader {
  /// Panics:
  /// Panics if `request` passed in is not starting with `builtin:react-refresh-loader`.
  pub fn with_request(mut self, request: Identifier) -> Self {
    debug_assert!(request.starts_with(REACT_REFRESH_LOADER_REQUEST));
    self.request = request;
    self
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Loader<RunnerContext> for ReactRefreshLoader {
  fn request(&self) -> Cow<'_, str> {
    Cow::Borrowed(self.request.as_str())
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    let supports_arrow_function = loader_context
      .context
      .options()
      .output
      .environment
      .supports_arrow_function();

    let mut source = content.try_into_string()?;

    if supports_arrow_function {
      source += r#"
function $RefreshSig$() { return $ReactRefreshRuntime$.createSignatureFunctionForTransform() }
function $RefreshReg$(type, id) { $ReactRefreshRuntime$.register(type, __webpack_module__.id + "_" + id) }
Promise.resolve().then(() => { $ReactRefreshRuntime$.refresh(__webpack_module__.id, __webpack_module__.hot) });
"#;
    } else {
      source += r#"
function $RefreshSig$() { return $ReactRefreshRuntime$.createSignatureFunctionForTransform() }
function $RefreshReg$(type, id) { $ReactRefreshRuntime$.register(type, __webpack_module__.id + "_" + id) }
Promise.resolve().then(function() { $ReactRefreshRuntime$.refresh(__webpack_module__.id, __webpack_module__.hot) });
"#;
    }
    let sm = loader_context.take_source_map();
    let additional_data = loader_context.take_additional_data();
    loader_context.finish_with((source, sm, additional_data));
    Ok(())
  }
}

pub const REACT_REFRESH_LOADER_REQUEST: &str = "builtin:react-refresh-loader";
