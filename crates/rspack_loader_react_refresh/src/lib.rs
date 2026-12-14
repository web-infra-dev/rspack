mod plugin;

pub use plugin::ReactRefreshLoaderPlugin;
use rspack_cacheable::{cacheable, cacheable_dyn};
use rspack_core::RunnerContext;
use rspack_error::Result;
use rspack_loader_runner::{Loader, LoaderContext, LoaderRequest};

#[cacheable]
#[derive(Default)]
pub struct ReactRefreshLoader {
  query: Option<Box<str>>,
}

impl ReactRefreshLoader {
  pub fn new(query: Option<Box<str>>) -> Self {
    Self { query }
  }
}

#[cacheable_dyn]
#[async_trait::async_trait]
impl Loader<RunnerContext> for ReactRefreshLoader {
  fn request(&self) -> LoaderRequest<'_> {
    LoaderRequest::Builtin {
      name: REACT_REFRESH_LOADER_REQUEST,
      query: self.query.as_deref(),
    }
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    let supports_arrow_function = loader_context
      .context
      .options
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
