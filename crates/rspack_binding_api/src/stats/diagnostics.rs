use napi::{
  Env,
  bindgen_prelude::{Array, Result, ToNapiValue},
  sys::napi_value,
};
use napi_derive::napi;
use rspack_collections::{Identifier, IdentifierMap, IdentifierSet};
use rspack_core::{ChunkGraph, ChunkUkey, Compilation, ModuleGraph, ModuleIdsArtifact};
use rspack_error::{Diagnostic, Display, Severity, StringDisplayer};

use super::{ModuleSnapshotRegistry, Stats};
use crate::error::RspackError;

#[napi(object, object_from_js = false)]
pub struct JsStatsError<'a> {
  pub name: Option<String>,
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: Option<napi_value>,
  pub message: String,
  pub chunk_name: Option<&'a str>,
  pub code: Option<String>,
  pub chunk_entry: Option<bool>,
  pub chunk_initial: Option<bool>,
  pub loc: Option<String>,
  pub file: Option<&'a str>,
  pub chunk_id: Option<&'a str>,
  pub details: Option<String>,
  pub stack: Option<String>,
  pub module_trace: Vec<JsStatsModuleTrace>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTrace {
  #[napi(ts_type = "ModuleSnapshot")]
  pub origin: napi_value,
  #[napi(ts_type = "ModuleSnapshot")]
  pub module: napi_value,
  pub dependencies: Vec<JsStatsModuleTraceDependency>,
}

#[napi(object, object_from_js = false)]
pub struct JsStatsModuleTraceDependency {
  pub loc: String,
}

#[derive(Default)]
pub(super) struct DiagnosticCounts {
  pub(super) errors: u32,
  pub(super) warnings: u32,
}

impl<'a> Stats<'a> {
  pub(super) fn diagnostic_counts(&self) -> IdentifierMap<DiagnosticCounts> {
    let mut counts = IdentifierMap::<DiagnosticCounts>::default();
    for diagnostic in self.compilation.diagnostics() {
      if let Some(id) = diagnostic.module_identifier {
        let count = counts.entry(id).or_default();
        count.errors += u32::from(diagnostic.is_error());
        count.warnings += u32::from(diagnostic.is_warn());
      }
    }
    counts
  }

  pub(super) fn diagnostics(
    &self,
    env: &Env,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<(napi_value, napi_value)> {
    let context = self.diagnostic_context(self.compilation.options.stats.colors);
    let mut convert = |items: &mut dyn Iterator<Item = &'a Diagnostic>| {
      let mut array = env.create_array(if context.is_some() {
        items.size_hint().0 as u32
      } else {
        0
      })?;
      if let Some(context) = &context {
        for (index, diagnostic) in items.enumerate() {
          let error = context.render(diagnostic, snapshots)?;
          env.run_in_scope(|| array.set(index as u32, error))?;
        }
      }
      unsafe { ToNapiValue::to_napi_value(env.raw(), array) }
    };
    // Both arrays are also consumed by counts, processWarnings and custom hooks.
    Ok((
      convert(&mut self.compilation.get_errors_sorted())?,
      convert(&mut self.compilation.get_warnings_sorted())?,
    ))
  }

  fn diagnostic_context(&self, colored: bool) -> Option<DiagnosticContext<'a>> {
    Some(DiagnosticContext {
      compilation: self.compilation,
      graph: self.module_graph()?,
      ids: self.try_module_ids_artifact()?,
      colored,
    })
  }
}

struct DiagnosticContext<'a> {
  compilation: &'a Compilation,
  graph: &'a ModuleGraph,
  ids: &'a ModuleIdsArtifact,
  colored: bool,
}

impl<'a> DiagnosticContext<'a> {
  fn reference(
    &self,
    id: Identifier,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<napi_value> {
    snapshots.reference(id, || {
      self
        .graph
        .module_by_identifier(&id)
        .map_or_default(|module| {
          (
            module.readable_identifier(&self.compilation.options.context),
            ChunkGraph::get_module_id(self.ids, id).cloned(),
          )
        })
    })
  }

  fn trace(
    &self,
    mut current: Option<Identifier>,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<Vec<JsStatsModuleTrace>> {
    let mut trace = Vec::new();
    let mut visited = IdentifierSet::default();
    while let Some(id) = current {
      if !visited.insert(id) || self.graph.module_by_identifier(&id).is_none() {
        break;
      }
      let Some(origin) = self.graph.get_issuer(&id) else {
        break;
      };
      let dependencies = self
        .graph
        .get_incoming_connections(&id)
        .filter_map(|connection| {
          let dependency = self.graph.dependency_by_id(&connection.dependency_id);
          Some(JsStatsModuleTraceDependency {
            loc: dependency.loc()?.to_string(),
          })
        })
        .collect();
      trace.push(JsStatsModuleTrace {
        origin: self.reference(origin.identifier(), snapshots)?,
        module: self.reference(id, snapshots)?,
        dependencies,
      });
      current = Some(origin.identifier());
    }
    Ok(trace)
  }

  fn render<'d>(
    &self,
    d: &'d Diagnostic,
    snapshots: &mut ModuleSnapshotRegistry<'_, 'a>,
  ) -> Result<JsStatsError<'d>>
  where
    'a: 'd,
  {
    let graph = &self.compilation.build_chunk_graph_artifact;
    let chunk = d
      .chunk
      .map(ChunkUkey::from)
      .map(|key| graph.chunk_by_ukey.expect_get(&key));
    let module_trace = self.trace(d.module_identifier, snapshots)?;
    let module = d
      .module_identifier
      .map(|id| self.reference(id, snapshots))
      .transpose()?;
    let code = d.code.clone();
    Ok(JsStatsError {
      name: code.clone(),
      message: StringDisplayer::new(self.colored, false)
        .emit_diagnostic(d)
        .expect("should print diagnostics"),
      code,
      module,
      loc: d.loc.as_ref().map(|loc| loc.to_string()),
      file: d.file.as_ref().map(|file| file.as_path().as_str()),
      chunk_name: chunk.and_then(|c| c.name()),
      chunk_entry: chunk.map(|c| c.has_runtime(&graph.chunk_group_by_ukey)),
      chunk_initial: chunk.map(|c| c.can_be_initial(&graph.chunk_group_by_ukey)),
      chunk_id: chunk.and_then(|c| c.id().map(|id| id.as_str())),
      details: d.details.clone(),
      stack: d.stack.clone(),
      module_trace,
    })
  }
}

pub(crate) fn create_stats_warnings<'a>(
  env: &'a Env,
  compilation: &Compilation,
  warnings: Vec<RspackError>,
  colored: Option<bool>,
) -> Result<Array<'a>> {
  let Some(context) = Stats::new(compilation).diagnostic_context(colored.unwrap_or(false)) else {
    return env.create_array(0);
  };
  let mut snapshots = ModuleSnapshotRegistry::new(env, compilation);
  let mut array = env.create_array(warnings.len() as u32)?;
  for (index, warning) in warnings.into_iter().enumerate() {
    let diagnostic = warning.into_diagnostic(Severity::Warning);
    let error = context.render(&diagnostic, &mut snapshots)?;
    env.run_in_scope(|| array.set(index as u32, error))?;
  }
  Ok(array)
}
