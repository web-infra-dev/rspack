use std::sync::{LazyLock, Mutex};

use async_trait::async_trait;
use rspack_core::{CompilerId, Loader, LoaderContext, LoaderRequest, RunnerContext};
use rspack_error::Result;
use rspack_loader_runner::{DisplayWithSuffix, Identifier};
use rspack_util::fx_hash::FxHashMap;
use serde_json::json;

pub struct SimpleLoader;

#[async_trait]
impl Loader<RunnerContext> for SimpleLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(SIMPLE_LOADER_REQUEST));
    &REQUEST
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    let export = format!("{}-simple", content.try_into_string()?);
    loader_context.finish_with(format!("module.exports = {}", json!(export)));
    Ok(())
  }
}
pub const SIMPLE_LOADER_REQUEST: &str = "builtin:test-simple-loader";

pub struct SimpleAsyncLoader;

#[async_trait]
impl Loader<RunnerContext> for SimpleAsyncLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(SIMPLE_ASYNC_LOADER_REQUEST));
    &REQUEST
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let Some(content) = loader_context.take_content() else {
      return Ok(());
    };
    loader_context.finish_with(format!("{}-async-simple", content.try_into_string()?));
    Ok(())
  }
}
pub const SIMPLE_ASYNC_LOADER_REQUEST: &str = "builtin:test-simple-async-loader";

pub struct PitchingLoader;

#[async_trait]
impl Loader<RunnerContext> for PitchingLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(PITCHING_LOADER_REQUEST));
    &REQUEST
  }

  async fn pitch(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    loader_context.finish_with(
      [
        loader_context
          .remaining_request()
          .display_with_suffix(loader_context.resource()),
        loader_context.previous_request().to_string(),
      ]
      .join(":"),
    );
    Ok(())
  }
}
pub const PITCHING_LOADER_REQUEST: &str = "builtin:test-pitching-loader";

pub struct PassthroughLoader;

#[async_trait]
impl Loader<RunnerContext> for PassthroughLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(PASS_THROUGH_LOADER_REQUEST));
    &REQUEST
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let patch_data = loader_context.take_all();
    loader_context.finish_with(patch_data);
    Ok(())
  }
}
pub const PASS_THROUGH_LOADER_REQUEST: &str = "builtin:test-passthrough-loader";

pub struct NoPassthroughLoader;

#[async_trait]
impl Loader<RunnerContext> for NoPassthroughLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(NO_PASS_THROUGH_LOADER_REQUEST));
    &REQUEST
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let (content, _, _) = loader_context.take_all();
    loader_context.finish_with(content);
    Ok(())
  }
}
pub const NO_PASS_THROUGH_LOADER_REQUEST: &str = "builtin:test-no-passthrough-loader";

// Keep counts across rebuilds without sharing them between compilers or resources.
static DEPENDENCY_LOADER_RUNS: LazyLock<Mutex<FxHashMap<(CompilerId, Identifier), usize>>> =
  LazyLock::new(Default::default);

pub struct DependencyLoader;

#[async_trait]
impl Loader<RunnerContext> for DependencyLoader {
  fn request(&self) -> &LoaderRequest {
    static REQUEST: LazyLock<LoaderRequest> =
      LazyLock::new(|| LoaderRequest::builtin(DEPENDENCY_LOADER_REQUEST));
    &REQUEST
  }

  async fn run(&self, loader_context: &mut LoaderContext<RunnerContext>) -> Result<()> {
    let dependency = loader_context
      .resource_path()
      .expect("test dependency loader requires a resource path")
      .with_file_name("overlap-dependency.txt");
    let transient_dependency = dependency.with_file_name("transient-dependency.txt");
    loader_context.add_file_dependency(transient_dependency.clone());
    assert!(
      !loader_context
        .existing_dependencies()
        .file
        .iter()
        .any(|item| item.as_path() == transient_dependency)
    );
    assert!(
      loader_context
        .dependencies()
        .file
        .iter()
        .any(|item| item.as_path() == transient_dependency)
    );
    assert!(
      loader_context
        .file_dependencies()
        .iter()
        .any(|item| item.as_path() == transient_dependency)
    );
    loader_context.remove_file_dependency(transient_dependency.clone());
    assert!(
      !loader_context
        .file_dependencies()
        .iter()
        .any(|item| item.as_path() == transient_dependency)
    );
    loader_context.add_file_dependency(dependency.clone());
    assert!(
      loader_context
        .file_dependencies()
        .iter()
        .any(|item| item.as_path() == dependency)
    );
    let value = loader_context
      .context
      .fs()
      .read_to_string(&dependency)
      .await?;
    let runs = {
      let mut runs = DEPENDENCY_LOADER_RUNS
        .lock()
        .expect("dependency loader run counter lock should not be poisoned");
      let count = runs
        .entry((
          loader_context.context.compiler_id(),
          loader_context.resource().into(),
        ))
        .or_default();
      *count += 1;
      *count
    };
    loader_context.finish_with(format!(
      "module.exports = {{ value: {}, runs: {runs} }};",
      json!(value.trim())
    ));
    Ok(())
  }
}
pub const DEPENDENCY_LOADER_REQUEST: &str = "builtin:test-dependency-loader";
