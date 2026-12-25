use std::sync::Arc;

use super::{
  TaskContext, build::BuildTask, lazy::process_unlazy_dependencies, writer::GraphUpdate,
};
use crate::{
  BoxModule, BuildContext, DependencyRef, ExportsInfoArtifact, ModuleIdentifier, SelfModule,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::TaskResult,
};

/// How the graph writer handles the build claim for a resolved dependency edge.
#[derive(Debug)]
pub(super) enum ModuleBuild {
  /// This edge won the claim. Its parent determines the issuer even if
  /// another edge arrives first.
  BuildOwner(ModuleIdentifier),
  /// Another edge claimed this module ID.
  ClaimedByOther(ModuleIdentifier),
  /// The worker bypassed the registry. The graph writer decides whether to
  /// schedule a build and resolves `SelfModule` directly to its issuer.
  Unclaimed(BoxModule),
}

impl ModuleBuild {
  pub(super) fn identifier(&self) -> ModuleIdentifier {
    match self {
      Self::BuildOwner(id) | Self::ClaimedByOther(id) => *id,
      Self::Unclaimed(module) => module.identifier(),
    }
  }

  pub(super) fn add_to_graph(
    self,
    context: &mut TaskContext,
    build_context: Arc<BuildContext>,
    origin: Option<ModuleIdentifier>,
    dependencies: Vec<DependencyRef>,
    from_unlazy: bool,
  ) -> TaskResult<TaskContext> {
    let is_self = matches!(&self, Self::Unclaimed(module) if module.is::<SelfModule>());
    let target = if is_self {
      origin.expect("self module should have issuer")
    } else {
      self.identifier()
    };
    tracing::trace!("Module created: {target}");
    let artifact = &mut context.artifact;
    let graph = &mut artifact.module_graph;
    let built = graph.module_by_identifier(&target).is_some();
    let lazy = &mut artifact.module_to_lazy_make;
    let requested_ids = if is_self {
      None
    } else if built {
      lazy.requested_forwarded_ids(target, &dependencies, origin)
    } else {
      lazy.record_pending_forwarded_ids(target, &dependencies, graph);
      None
    };

    if let Some(fresh) = &mut context.fresh_graph {
      lazy.record_star_edges(origin, target, &dependencies);
      // The registry has already scheduled the unique build for this target.
      fresh.update_graph(GraphUpdate::Resolved {
        origin,
        target,
        claim: self,
        dependencies,
      });
    } else {
      let added = self.connect(
        graph,
        &mut context.exports_info_artifact,
        target,
        origin,
        dependencies,
      );
      if added && let Self::Unclaimed(module) = self {
        return Ok(vec![Box::new(BuildTask {
          build_context,
          module,
          module_build_cache: context.module_build_cache.clone(),
          force_build: context.force_build_modules.contains_key(&target),
        })]);
      }
      if from_unlazy && built && !is_self {
        artifact.affected_modules.mark_as_add(&target);
      }
    }

    if let Some(forwarded_ids) = requested_ids {
      return Ok(process_unlazy_dependencies(
        &mut artifact.module_to_lazy_make,
        &mut artifact.module_graph,
        target,
        forwarded_ids,
      ));
    }
    Ok(vec![])
  }

  /// Apply edges in scheduler order, even if a duplicate beat its build owner.
  /// Only the owner sets the issuer on a previously inserted placeholder.
  pub(super) fn connect(
    &self,
    graph: &mut ModuleGraph,
    exports: &mut ExportsInfoArtifact,
    target: ModuleIdentifier,
    origin: Option<ModuleIdentifier>,
    dependencies: Vec<DependencyRef>,
  ) -> bool {
    let added = graph.module_graph_module_by_identifier(&target).is_none();
    if added {
      let mut node = ModuleGraphModule::new(target);
      if !matches!(self, Self::ClaimedByOther(_)) {
        node.set_issuer_if_unset(origin);
      }
      graph.add_module_graph_module(node);
      exports.new_exports_info(target);
    } else if matches!(self, Self::BuildOwner(_)) {
      graph
        .module_graph_module_by_identifier_mut(&target)
        .set_issuer_if_unset(origin);
    }
    for dependency in dependencies {
      graph.connect_dependency(origin, *dependency.id(), target);
      graph.add_dependency_ref(dependency);
    }
    added
  }
}
