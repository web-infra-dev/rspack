//! Compiler-local experiments registered separately from the reporting plugin.
//! The caller selects the next trial and decides what to read from each graph.
mod split;
mod state;
mod tree;

use std::{fmt, mem, time::Instant};

use rspack_core::{
  BuildModuleGraphArtifact, Compilation, CompilationId, CompilationOptimizeChunks,
  CompilationOptimizeDependencies, CompilerAfterEmit, CompilerDone, CompilerFailed,
  ExportsInfoArtifact, Plugin, SideEffectsOptimizeArtifact,
};
use rspack_error::{Diagnostic, Error, Result, error};
use rspack_hook::{plugin, plugin_hook};
use rspack_util::fx_hash::FxDashMap;
pub use split::SplitTemplate;
use state::Graph;
use tree::Checkpoint;

use crate::RsdoctorPlugin;

/// An empty request restores the original side-effect analysis and thresholds.
#[derive(Default)]
pub struct Trial {
  pub min_size: Option<u32>,
  pub pure: Vec<String>,
}

/// Elapsed milliseconds for the passes executed in this trial.
#[derive(Default)]
pub struct Timings {
  pub snapshot: f64,
  pub restore: f64,
  pub dependencies: f64,
  pub graph: f64,
  pub chunks: f64,
}

fn ms(start: Instant) -> f64 {
  start.elapsed().as_secs_f64() * 1000.0
}

struct Session {
  checkpoint: Checkpoint,
  snapshot: Option<Box<Graph>>,
  snapshot_ms: f64,
}

#[plugin]
pub struct RsdoctorOptimizationPlugin {
  template: SplitTemplate,
  sessions: FxDashMap<CompilationId, Session>,
}

impl fmt::Debug for RsdoctorOptimizationPlugin {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("RsdoctorOptimizationPlugin")
  }
}

impl RsdoctorOptimizationPlugin {
  pub fn new(template: SplitTemplate) -> Self {
    Self::new_inner(template, Default::default())
  }

  async fn replay(
    &self,
    c: &mut Compilation,
    checkpoint: Checkpoint,
    snapshot_ms: f64,
  ) -> Result<()> {
    let hooks = RsdoctorPlugin::get_compilation_hooks(c.id());
    let mut unsplit = mem::take(&mut c.build_chunk_graph_artifact);
    let mut diagnostics = c.diagnostics().len();
    let mut trial = Trial::default();
    let mut timings = Timings {
      snapshot: snapshot_ms,
      ..Default::default()
    };
    let mut original_states = None;
    loop {
      let start = Instant::now();
      split::restore(&mut c.build_chunk_graph_artifact, &unsplit);
      c.diagnostics_mut().truncate(diagnostics);
      timings.restore += ms(start);
      let start = Instant::now();
      self.template.run(c, trial.min_size).await?;
      timings.chunks = ms(start);
      let next = hooks.borrow().optimization_trial.call(c, &timings).await?;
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
    let start = Instant::now();
    modules.get_module_graph_mut().checkpoint();
    exports.checkpoint();
    Session {
      checkpoint: Checkpoint {
        async_modules: c.async_modules_artifact.iter().copied().collect(),
        diagnostics: c.diagnostics().len(),
      },
      snapshot: None,
      snapshot_ms: ms(start),
    }
  });
  Ok(None)
}

#[plugin_hook(CompilationOptimizeChunks for RsdoctorOptimizationPlugin, stage = Compilation::OPTIMIZE_CHUNKS_STAGE_BASIC - 1)]
async fn optimize_chunks(&self, c: &mut Compilation) -> Result<Option<bool>> {
  // optimizeChunks can bail and restart. Only the first call sees the unsplit graph.
  if let Some(mut session) = self.sessions.get_mut(&c.id())
    && session.snapshot.is_none()
  {
    let start = Instant::now();
    session.snapshot = Some(Box::new(Graph::capture(c)));
    session.snapshot_ms += ms(start);
  }
  Ok(None)
}

#[plugin_hook(CompilerAfterEmit for RsdoctorOptimizationPlugin, stage = i32::MAX)]
async fn after_emit(&self, c: &mut Compilation) -> Result<()> {
  let Some((_, session)) = self.sessions.remove(&c.id()) else {
    return Ok(());
  };
  if c.get_errors().next().is_some() {
    return Ok(());
  }
  let Some(graph) = session.snapshot else {
    return Ok(());
  };
  let scope = graph.enter(c);
  self
    .replay(scope.compilation, session.checkpoint, session.snapshot_ms)
    .await
}

// A suppressed emit or a failure before afterEmit would otherwise retain a
// complete snapshot until the next build or until the compiler is dropped.
#[plugin_hook(CompilerDone for RsdoctorOptimizationPlugin)]
async fn done(&self, c: &Compilation) -> Result<()> {
  self.sessions.remove(&c.id());
  Ok(())
}

#[plugin_hook(CompilerFailed for RsdoctorOptimizationPlugin)]
async fn failed(&self, c: &Compilation, _error: &Error) -> Result<()> {
  self.sessions.remove(&c.id());
  Ok(())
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
    ctx.compiler_hooks.after_emit.tap(after_emit::new(self));
    ctx.compiler_hooks.done.tap(done::new(self));
    ctx.compiler_hooks.failed.tap(failed::new(self));
    Ok(())
  }

  fn clear_cache(&self, id: CompilationId) {
    self.sessions.remove(&id);
  }
}
