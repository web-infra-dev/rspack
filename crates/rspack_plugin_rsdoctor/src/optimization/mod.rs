//! Compiler-local experiments registered separately from the reporting plugin.
//! The caller selects the next trial and decides what to read from each graph.
mod split;
mod tree;

use std::{fmt, future::Future, mem, pin::Pin, time::Instant};

use rspack_core::{
  BuildModuleGraphArtifact, Compilation, CompilationId, CompilationOptimizeChunks,
  CompilationOptimizeDependencies, ExportsInfoArtifact, Plugin, SideEffectsOptimizeArtifact,
};
use rspack_error::{Diagnostic, Result, error};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::fx_hash::FxDashMap;
pub use split::SplitTemplate;
use tree::Checkpoint;

/// An empty request restores the original side-effect analysis and thresholds.
#[derive(Default)]
pub struct Trial {
  pub min_size: Option<u32>,
  pub pure: Vec<String>,
}

/// Elapsed milliseconds for the passes executed in this trial.
#[derive(Default)]
pub struct Timings {
  pub restore: f64,
  pub dependencies: f64,
  pub graph: f64,
  pub chunks: f64,
}

fn ms(start: Instant) -> f64 {
  start.elapsed().as_secs_f64() * 1000.0
}

/// Inspect the current graph before returning a future for the next request.
/// The graph is borrowed only for this call. Returning `None` resumes the host build.
pub type OnTrial = Box<
  dyn Fn(&Compilation, Timings) -> Pin<Box<dyn Future<Output = Result<Option<Trial>>> + Send>>
    + Send
    + Sync,
>;

#[plugin]
pub struct RsdoctorOptimizationPlugin {
  template: SplitTemplate,
  on_trial: OnTrial,
  // None marks an active or completed session. Hooks may run more than once.
  sessions: FxDashMap<CompilationId, Option<Checkpoint>>,
}

impl fmt::Debug for RsdoctorOptimizationPlugin {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("RsdoctorOptimizationPlugin")
  }
}

impl RsdoctorOptimizationPlugin {
  pub fn new(template: SplitTemplate, on_trial: OnTrial) -> Self {
    Self::new_inner(template, on_trial, Default::default())
  }

  async fn replay(&self, c: &mut Compilation, checkpoint: Checkpoint) -> Result<()> {
    let mut unsplit = mem::take(&mut c.build_chunk_graph_artifact);
    let mut diagnostics = c.diagnostics().len();
    let mut trial = Trial::default();
    let mut timings = Timings::default();
    let mut original_states = None;
    loop {
      let start = Instant::now();
      split::restore(c, &unsplit);
      c.diagnostics_mut().truncate(diagnostics);
      timings.restore += ms(start);
      let start = Instant::now();
      self.template.run(c, trial.min_size).await?;
      timings.chunks = ms(start);
      let next = (self.on_trial)(c, timings).await?;
      timings = Timings::default();
      let Some(next) = next else { break };
      if next.pure != trial.pure {
        let states = original_states.get_or_insert_with(|| {
          c.build_module_graph_artifact
            .side_effects_state_artifact
            .clone()
        });
        checkpoint
          .rebuild(c, states, &next.pure, &mut timings)
          .await?;
        unsplit = mem::take(&mut c.build_chunk_graph_artifact);
        diagnostics = c.diagnostics().len();
      }
      trial = next;
    }
    if let Some(states) = original_states.filter(|_| !trial.pure.is_empty()) {
      checkpoint.rebuild(c, &states, &[], &mut timings).await?;
    } else {
      c.diagnostics_mut().truncate(diagnostics);
      c.build_chunk_graph_artifact = unsplit;
    }
    Ok(())
  }
}

#[plugin_hook(CompilationOptimizeDependencies for RsdoctorOptimizationPlugin, stage = i32::MIN)]
async fn checkpoint(
  &self,
  c: &Compilation,
  _redirects: &mut SideEffectsOptimizeArtifact,
  modules: &mut BuildModuleGraphArtifact,
  exports: &mut ExportsInfoArtifact,
  _diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<bool>> {
  // Any enabled pass can record trial-only chunk mutations that outlive graph restoration.
  if c.incremental.enabled() {
    return Err(error!(
      "Rsdoctor optimization requires a non-incremental compilation. Set `incremental: false`."
    ));
  }
  self.sessions.entry(c.id()).or_insert_with(|| {
    modules.get_module_graph_mut().checkpoint();
    exports.checkpoint();
    Some(Checkpoint {
      async_modules: c.async_modules_artifact.iter().copied().collect(),
      diagnostics: c.diagnostics().len(),
    })
  });
  Ok(None)
}

#[plugin_hook(CompilationOptimizeChunks for RsdoctorOptimizationPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_BASIC - 1)]
async fn optimize_chunks(&self, c: &mut Compilation) -> Result<Option<bool>> {
  let checkpoint = self
    .sessions
    .get_mut(&c.id())
    .and_then(|mut slot| slot.take());
  if let Some(checkpoint) = checkpoint {
    self.replay(c, checkpoint).await?;
  }
  Ok(None)
}

impl Plugin for RsdoctorOptimizationPlugin {
  fn name(&self) -> &'static str {
    "rsdoctor.Optimization"
  }

  fn apply(&self, ctx: &mut rspack_core::ApplyContext<'_>) -> Result<()> {
    ctx
      .compilation_hooks
      .optimize_dependencies
      .tap(checkpoint::new(self));
    ctx
      .compilation_hooks
      .optimize_chunks
      .tap(optimize_chunks::new(self));
    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    self.sessions.remove(&id);
  }
}
