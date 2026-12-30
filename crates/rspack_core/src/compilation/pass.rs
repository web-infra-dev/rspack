use async_trait::async_trait;
use futures::future::BoxFuture;
use rspack_error::Result;

use crate::{
  Compilation, artifacts::IncrementalArtifacts, incremental::IncrementalPasses, logger::Logger,
};

// Allow the default run method to use the same runner as the pass pipeline.
#[doc(hidden)]
pub trait AsPass {
  fn as_pass(&self) -> &dyn PassExt;
}

impl<T: PassExt> AsPass for T {
  fn as_pass(&self) -> &dyn PassExt {
    self
  }
}

/// A compilation pass that transforms the compilation state.
///
/// Inspired by rustc's MirPass design. Each pass implements `run_pass`
/// with its core logic. The pass runner handles timing and incremental artifacts.
#[async_trait]
pub trait PassExt: AsPass + Send + Sync {
  /// The name of this pass, used for logging and profiling.
  fn name(&self) -> &'static str;

  /// Core pass logic.
  async fn run_pass(&self, compilation: &mut Compilation) -> Result<()>;

  /// Artifact groups associated with this pass in the compiler pipeline.
  fn incremental_passes(&self) -> IncrementalPasses {
    IncrementalPasses::empty()
  }

  /// Finalize a successful pass before capturing its incremental artifacts.
  async fn after_pass(&self, _compilation: &mut Compilation) -> Result<()> {
    Ok(())
  }

  /// Whether this pass is enabled for this compilation.
  fn is_enabled(&self, _compilation: &Compilation) -> bool {
    true
  }

  // Box the shared runner directly, without a separate async state machine per pass.
  fn run<'p: 'f, 'c: 'f, 'f>(
    &'p self,
    compilation: &'c mut Compilation,
  ) -> BoxFuture<'f, Result<()>>
  where
    Self: 'f,
  {
    Box::pin(run(self.as_pass(), compilation, None))
  }
}

pub(super) async fn run(
  pass: &dyn PassExt,
  compilation: &mut Compilation,
  incremental_artifacts: Option<&mut IncrementalArtifacts>,
) -> Result<()> {
  if !pass.is_enabled(compilation) {
    return Ok(());
  }
  let logger = compilation.get_logger("rspack.Compilation");
  let start = logger.time(pass.name());

  let incremental_passes = pass.incremental_passes();
  let mut incremental_artifacts = incremental_artifacts.filter(|_| !incremental_passes.is_empty());
  if let Some(incremental_artifacts) = incremental_artifacts.as_deref_mut() {
    incremental_artifacts.recover(incremental_passes, compilation);
  }
  let result = match pass.run_pass(compilation).await {
    Ok(()) => pass.after_pass(compilation).await,
    Err(error) => Err(error),
  };
  if result.is_ok()
    && let Some(incremental_artifacts) = incremental_artifacts
  {
    incremental_artifacts.capture(incremental_passes, compilation);
  }

  logger.time_end(start);
  result
}
