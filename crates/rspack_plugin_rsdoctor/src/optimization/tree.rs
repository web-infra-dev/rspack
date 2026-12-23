use std::time::Instant;

use rspack_collections::IdentifierMap;
use rspack_core::{
  Compilation, ConnectionState, ModuleIdentifier, SideEffectsStateArtifact,
  build_chunk_graph::build_chunk_graph,
};
use rspack_error::{Result, error};

use super::Timings;

pub(super) struct Checkpoint {
  pub async_modules: Vec<ModuleIdentifier>,
  pub diagnostics: usize,
}

fn assume_pure(c: &mut Compilation, files: &[String]) -> Result<()> {
  let graph = c.get_module_graph();
  let states = &c.build_module_graph_artifact.side_effects_state_artifact;
  let mut evaluation = graph
    .modules_keys()
    .filter_map(|id| {
      states
        .module_evaluation_side_effects_state(id)
        .map(|state| (*id, state))
    })
    .collect::<IdentifierMap<_>>();
  let mut ids = Vec::new();
  for file in files {
    let before = ids.len();
    ids.extend(graph.modules().filter_map(|(id, module)| {
      (module.name_for_condition().as_deref() == Some(file.as_str())).then_some(*id)
    }));
    if before == ids.len() {
      return Err(error!("Pure override did not match {file}"));
    }
  }
  let states = &mut c.build_module_graph_artifact.side_effects_state_artifact;
  for id in ids {
    states.entry(id).or_default().side_effect_free = true;
    evaluation.insert(id, ConnectionState::Active(false));
  }
  states.set_module_evaluation_side_effects_states(evaluation);
  Ok(())
}

impl Checkpoint {
  pub async fn rebuild(
    &self,
    c: &mut Compilation,
    states: &SideEffectsStateArtifact,
    pure: &[String],
    timings: &mut Timings,
  ) -> Result<()> {
    let start = Instant::now();
    c.module_graph_cache_artifact.unfreeze();
    c.build_chunk_graph_artifact = Default::default();
    // Collection is enabled during make, which is not replayed. Preserve
    // that choice so a rebuilt baseline can still emit direct ESM exports.
    let collect_modules = c.circular_modules.modules_mut().is_some();
    let collect_paths = c.circular_modules.cycle_paths().is_some();
    *c.circular_modules = Default::default();
    if collect_modules {
      c.circular_modules.enable_collect_modules();
    }
    if collect_paths {
      c.circular_modules.enable_collect_cycle_paths();
    }
    *c.side_effects_optimize_artifact = Default::default();
    c.get_module_graph_mut().reset();
    c.exports_info_artifact.reset();
    c.build_module_graph_artifact
      .side_effects_state_artifact
      .clone_from(states);
    c.async_modules_artifact.clear();
    c.async_modules_artifact
      .extend(self.async_modules.iter().copied());
    c.diagnostics_mut().truncate(self.diagnostics);
    c.get_module_graph_mut().checkpoint();
    c.exports_info_artifact.checkpoint();
    timings.restore += super::ms(start);
    let start = Instant::now();
    if !pure.is_empty() {
      assume_pure(c, pure)?;
    }
    let driver = c.plugin_driver.clone();
    let hooks = &driver.compilation_hooks;
    let mut diagnostics = Vec::new();
    let mut redirects = c.side_effects_optimize_artifact.steal();
    let mut modules = c.build_module_graph_artifact.steal();
    let mut exports = c.exports_info_artifact.steal();
    let result = loop {
      match hooks
        .optimize_dependencies
        .call(
          c,
          &mut redirects,
          &mut modules,
          &mut exports,
          &mut diagnostics,
        )
        .await
      {
        Ok(Some(true)) => continue,
        result => break result,
      }
    };
    c.side_effects_optimize_artifact = redirects.into();
    c.build_module_graph_artifact = modules.into();
    c.exports_info_artifact = exports.into();
    result?;
    c.extend_diagnostics(diagnostics);
    timings.dependencies = super::ms(start);
    let start = Instant::now();
    c.module_graph_cache_artifact.freeze();
    build_chunk_graph(c)?;
    let mut diagnostics = Vec::new();
    let mut circular = c.circular_modules.steal();
    let result = loop {
      match hooks
        .optimize_modules
        .call(c, &mut circular, &mut diagnostics)
        .await
      {
        Ok(Some(true)) => continue,
        result => break result,
      }
    };
    c.circular_modules = circular.into();
    result?;
    c.extend_diagnostics(diagnostics);
    hooks.after_optimize_modules.call(c).await?;
    timings.graph = super::ms(start);
    Ok(())
  }
}
