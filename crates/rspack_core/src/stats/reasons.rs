use std::{borrow::Cow, cmp::Ordering};

use rayon::prelude::*;
use rspack_collections::{IdentifierDashMap, IdentifierSet};
use rustc_hash::FxHashMap;

use super::{Stats, StatsModuleReason, StatsModuleReference, get_stats_module_name_and_id};
use crate::{
  ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleId, ModuleIdentifier,
  ModuleIdsArtifact, RuntimeSpec,
};

type ReasonOrigins<'a> = IdentifierDashMap<Option<(Cow<'a, str>, Option<ModuleId>)>>;

pub struct StatsReasonRequest {
  pub module: ModuleIdentifier,
  pub executed: bool,
  pub views: Vec<StatsReasonViewRequest>,
}

pub struct StatsReasonViewRequest {
  pub id: u32,
  pub runtime: Option<usize>,
}

pub struct StatsReasonList<'a> {
  pub module_references: Vec<StatsModuleReference<'a>>,
  pub reasons: Vec<StatsModuleReason<'a>>,
  pub views: Vec<StatsReasonView>,
}

pub struct StatsReasonView {
  pub ids: Vec<u32>,
  pub activity: Vec<u32>,
  pub order: Vec<u32>,
}

impl Stats<'_> {
  pub fn reason_module_chunks(&self, origin: ModuleIdentifier) -> Option<u32> {
    self
      .build_chunk_graph_artifact()
      .chunk_graph
      .get_chunk_graph_module(origin)
      .map(|module| module.chunks.len() as u32)
  }

  fn reason_metadata<'a>(
    &'a self,
    graph: &'a ModuleGraph,
    module_ids: &ModuleIdsArtifact,
    origins: &ReasonOrigins<'a>,
    connection: &ModuleGraphConnection,
    executed: bool,
    active: bool,
  ) -> StatsModuleReason<'a> {
    let context = &self.options().context;
    let name_and_id = |identifier: Option<ModuleIdentifier>| {
      let id = identifier?;
      if let Some(origin) = origins.get(&id) {
        return origin.value().clone();
      }
      // Module methods may run nested Rayon work that looks up the same origin.
      // Compute the candidate before taking the shard's write lock.
      let candidate = graph.module_by_identifier(&id).map(|module| {
        if executed {
          (module.readable_identifier(context), None)
        } else {
          get_stats_module_name_and_id(module, module_ids, context)
        }
      });
      origins.entry(id).or_insert(candidate).value().clone()
    };
    let (module_name, module_id) = name_and_id(connection.original_module_identifier).unzip();
    let (resolved_module_name, resolved_module_id) =
      name_and_id(connection.resolved_original_module_identifier).unzip();
    let dependency = graph.dependency_by_id(&connection.dependency_id);
    let (r#type, user_request) = if let Some(d) = dependency.as_module_dependency() {
      (Some(d.dependency_type().as_str()), Some(d.user_request()))
    } else if let Some(d) = dependency.as_context_dependency() {
      (
        Some(d.dependency_type().as_str()),
        Some(d.request().as_str()),
      )
    } else {
      (None, None)
    };
    StatsModuleReason {
      module_identifier: connection.original_module_identifier,
      module_name,
      module_id: module_id.flatten(),
      resolved_module_identifier: connection.resolved_original_module_identifier,
      resolved_module_name,
      resolved_module_id: resolved_module_id.flatten(),
      r#type,
      user_request,
      explanation: graph
        .get_dep_meta_if_existing(&connection.dependency_id)
        .and_then(|meta| meta.explanation),
      active,
      loc: dependency.loc().map(|loc| loc.to_string()),
    }
  }

  pub fn get_reason_lists<'a>(
    &'a self,
    requests: Vec<StatsReasonRequest>,
    runtimes: &[RuntimeSpec],
  ) -> Vec<StatsReasonList<'a>> {
    if requests.is_empty() {
      return Vec::new();
    }
    let build_graph = self.try_build_module_graph_artifact();
    let module_ids = self.try_module_ids_artifact();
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
    let executor_cache = ModuleGraphCacheArtifact::default();
    // A module can be an origin in many lists, with different IDs in the
    // compilation and execution graphs. Activity remains specific to each view.
    let origins = [ReasonOrigins::default(), ReasonOrigins::default()];

    requests
      .into_par_iter()
      .map(|request| {
        let graph_and_exports = if request.executed {
          executor.map(|(graph, exports)| (graph, &executor_cache, exports))
        } else {
          build_graph
            .zip(graph_cache)
            .zip(exports_info)
            .map(|((artifact, cache), exports)| (artifact.get_module_graph(), cache, exports))
        };
        let Some(((graph, cache, exports), (artifact, module_ids))) =
          graph_and_exports.zip(build_graph.zip(module_ids))
        else {
          return empty_list(request);
        };
        let Some(module) = graph.module_graph_module_by_identifier(&request.module) else {
          return empty_list(request);
        };
        let is_active = |connection: &ModuleGraphConnection, runtime: Option<usize>| {
          connection.is_active(
            graph,
            runtime.map(|index| &runtimes[index]),
            cache,
            &artifact.side_effects_state_artifact,
            exports,
          )
        };
        let first_runtime = request.views[0].runtime;
        let origins = &origins[usize::from(request.executed)];
        let mut entries = module
          .incoming_connections()
          .iter()
          .filter_map(|id| {
            let connection = graph.connection_by_id(id)?;
            let reason = self.reason_metadata(
              graph,
              module_ids,
              origins,
              connection,
              request.executed,
              is_active(connection, first_runtime),
            );
            Some((reason, connection))
          })
          .collect::<Vec<_>>();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        // Module reference registration visits all legacy rows, including rows later
        // omitted from JSON. Activity sorts after both identifiers, so their
        // first occurrence is the same for every runtime view of this list.
        let mut seen = IdentifierSet::default();
        let mut module_references = Vec::new();
        for (reason, _) in &entries {
          for (identifier, id) in [
            (reason.module_identifier, &reason.module_id),
            (
              reason.resolved_module_identifier,
              &reason.resolved_module_id,
            ),
          ] {
            if let Some(identifier) = identifier
              && seen.insert(identifier)
            {
              module_references.push(StatsModuleReference {
                identifier,
                name: reason.module_name.clone().unwrap_or_default(),
                id: id.clone(),
              });
            }
          }
        }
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
              order.sort_unstable_by(|&a, &b| compare(a, b));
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
          module_references,
          reasons: entries.into_iter().map(|(reason, _)| reason).collect(),
          views,
        }
      })
      .collect()
  }
}

fn empty_list(request: StatsReasonRequest) -> StatsReasonList<'static> {
  StatsReasonList {
    module_references: Vec::new(),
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
  // Mirror StatsModuleReason's derived ordering, replacing its activity field.
  a.module_identifier
    .cmp(&b.module_identifier)
    .then_with(|| a.module_name.cmp(&b.module_name))
    .then_with(|| a.module_id.cmp(&b.module_id))
    .then_with(|| {
      a.resolved_module_identifier
        .cmp(&b.resolved_module_identifier)
    })
    .then_with(|| a.resolved_module_name.cmp(&b.resolved_module_name))
    .then_with(|| a.resolved_module_id.cmp(&b.resolved_module_id))
    .then_with(|| a.r#type.cmp(&b.r#type))
    .then_with(|| a.user_request.cmp(&b.user_request))
    .then_with(|| a.explanation.cmp(&b.explanation))
    .then_with(|| a_active.cmp(&b_active))
    .then_with(|| a.loc.cmp(&b.loc))
}
