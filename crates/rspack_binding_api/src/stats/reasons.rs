use std::cmp::Ordering;

use rayon::prelude::*;
use rspack_core::{
  ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier, RuntimeSpec,
};
use rspack_util::sort::SortExt;
use rustc_hash::FxHashMap;

use super::Stats;

// Within a graph the two identifiers determine the display names and module IDs.
// Sorting therefore needs no origin lookups, string copies or shared map locks.
pub struct StatsModuleReason<'s> {
  pub module_identifier: Option<ModuleIdentifier>,
  pub resolved_module_identifier: Option<ModuleIdentifier>,

  pub r#type: Option<&'static str>,
  pub user_request: Option<&'s str>,
  pub explanation: Option<&'static str>,
  pub active: bool,
  pub loc: Option<String>,
}

pub struct StatsReasonRequest<'a> {
  pub module: ModuleIdentifier,
  pub executed: bool,
  pub views: Vec<StatsReasonViewRequest<'a>>,
}

pub struct StatsReasonViewRequest<'a> {
  pub id: u32,
  pub runtime: Option<&'a RuntimeSpec>,
}

impl StatsReasonViewRequest<'_> {
  // RuntimeSpec's joined key can collide (e.g. "a_b" and {"a", "b"}).
  // Compare actual members without cloning or sorting a set per chunk.
  pub(super) fn matches(&self, other: Option<&RuntimeSpec>) -> bool {
    match (self.runtime, other) {
      (None, None) => true,
      (Some(a), Some(b)) => a.len() == b.len() && a.iter().all(|name| b.contains(name)),
      _ => false,
    }
  }
}

pub struct StatsReasonList<'a> {
  pub executed: bool,
  pub reasons: Vec<StatsModuleReason<'a>>,
  pub views: Vec<StatsReasonView>,
}

pub struct StatsReasonView {
  pub ids: Vec<u32>,
  pub activity: Vec<u32>,
  pub order: Vec<u32>,
}

impl<'a> Stats<'a> {
  pub fn reason_module_chunks(&self, origin: ModuleIdentifier) -> Option<u32> {
    self
      .chunks()
      .chunk_graph
      .try_get_module_chunks(&origin)
      .map(|module| module.len() as u32)
  }

  fn reason_metadata(
    graph: &'a ModuleGraph,
    connection: &ModuleGraphConnection,
    active: bool,
  ) -> StatsModuleReason<'a> {
    let dependency = graph.dependency_by_id(&connection.dependency_id);
    let (r#type, user_request) = if let Some(d) = dependency.as_module_dependency() {
      (Some(d.dependency_type().as_str()), Some(d.user_request()))
    } else if let Some(d) = dependency.as_context_dependency() {
      (Some(d.dependency_type().as_str()), Some(d.request()))
    } else {
      (None, None)
    };
    StatsModuleReason {
      module_identifier: connection.original_module_identifier,
      resolved_module_identifier: connection.resolved_original_module_identifier,
      r#type,
      user_request,
      explanation: graph
        .get_dep_meta_if_existing(&connection.dependency_id)
        .and_then(|meta| meta.explanation),
      active,
      loc: dependency.loc().map(|loc| loc.to_string()),
    }
  }

  pub fn get_reason_lists(
    &self,
    requests: Vec<StatsReasonRequest<'_>>,
  ) -> Vec<StatsReasonList<'a>> {
    if requests.is_empty() {
      return Vec::new();
    }
    let build_graph = self.try_build_module_graph_artifact();
    let graph_cache = self.try_module_graph_cache_artifact();
    let exports_info = self.try_exports_info_artifact();
    let executor = requests
      .iter()
      .any(|request| request.executed)
      .then(|| {
        self
          .module_executor_module_graph()
          .zip(self.module_executor_exports_info_artifact())
      })
      .flatten();
    let executor_cache = executor.map(|_| ModuleGraphCacheArtifact::default());
    requests
      .into_par_iter()
      .map(|request| {
        let graph_and_exports = if request.executed {
          executor
            .zip(executor_cache.as_ref())
            .map(|((graph, exports), cache)| (graph, cache, exports))
        } else {
          build_graph
            .zip(graph_cache)
            .zip(exports_info)
            .map(|((artifact, cache), exports)| (artifact.get_module_graph(), cache, exports))
        };
        let Some(((graph, cache, exports), artifact)) = graph_and_exports.zip(build_graph) else {
          return empty_list(request);
        };
        let Some(module) = graph.module_graph_module_by_identifier(&request.module) else {
          return empty_list(request);
        };
        let is_active = |connection: &ModuleGraphConnection, runtime: Option<&RuntimeSpec>| {
          connection.is_active(
            graph,
            runtime,
            cache,
            &artifact.side_effects_state_artifact,
            exports,
          )
        };
        let first_runtime = request.views[0].runtime;
        let mut entries = Vec::with_capacity(module.incoming_connections().len());
        for id in module.incoming_connections() {
          let Some(connection) = graph.connection_by_id(id) else {
            continue;
          };
          let reason =
            Self::reason_metadata(graph, connection, is_active(connection, first_runtime));
          entries.push((reason, connection));
        }
        entries.sort_by_dyn(&|a, b| compare_with_activity(&a.0, &b.0, a.0.active, b.0.active));

        let multiple_views = request.views.len() > 1;
        let mut masks = FxHashMap::<Vec<u32>, usize>::default();
        let mut views: Vec<StatsReasonView> = Vec::with_capacity(request.views.len());
        for (position, view) in request.views.into_iter().enumerate() {
          let mut activity = vec![0; entries.len().div_ceil(32)];
          for (index, (reason, connection)) in entries.iter().enumerate() {
            let active = if position == 0 || !connection.conditional {
              reason.active
            } else {
              is_active(connection, view.runtime)
            };
            if active {
              activity[index / 32] |= 1 << (index % 32);
            }
          }
          if let Some(&existing) = masks.get(&activity) {
            views[existing].ids.push(view.id);
            continue;
          }
          let order = if position == 0 {
            Vec::new()
          } else {
            let activity_at = |index: usize| activity[index / 32] & (1 << (index % 32)) != 0;
            let compare = |a: u32, b: u32| {
              let (a, b) = (a as usize, b as usize);
              compare_with_activity(&entries[a].0, &entries[b].0, activity_at(a), activity_at(b))
            };
            let indices = 0..u32::try_from(entries.len()).expect("stats reason list exceeds u32");
            if indices
              .clone()
              .is_sorted_by(|a, b| compare(*a, *b) != Ordering::Greater)
            {
              Vec::new()
            } else {
              let mut order = indices.collect::<Vec<_>>();
              order.sort_by_dyn(&|&a, &b| compare(a, b));
              order
            }
          };
          if multiple_views {
            masks.insert(activity.clone(), views.len());
          }
          views.push(StatsReasonView {
            ids: vec![view.id],
            activity,
            order,
          });
        }

        StatsReasonList {
          executed: request.executed,
          reasons: entries.into_iter().map(|(reason, _)| reason).collect(),
          views,
        }
      })
      .collect()
  }
}

fn empty_list(request: StatsReasonRequest<'_>) -> StatsReasonList<'static> {
  StatsReasonList {
    executed: request.executed,
    reasons: Vec::new(),
    views: vec![StatsReasonView {
      ids: request.views.into_iter().map(|view| view.id).collect(),
      activity: Vec::new(),
      order: Vec::new(),
    }],
  }
}

fn compare_with_activity(
  a: &StatsModuleReason<'_>,
  b: &StatsModuleReason<'_>,
  a_active: bool,
  b_active: bool,
) -> Ordering {
  a.module_identifier
    .cmp(&b.module_identifier)
    .then_with(|| {
      a.resolved_module_identifier
        .cmp(&b.resolved_module_identifier)
    })
    .then_with(|| a.r#type.cmp(&b.r#type))
    .then_with(|| a.user_request.cmp(&b.user_request))
    .then_with(|| a.explanation.cmp(&b.explanation))
    .then_with(|| a_active.cmp(&b_active))
    .then_with(|| a.loc.cmp(&b.loc))
}
