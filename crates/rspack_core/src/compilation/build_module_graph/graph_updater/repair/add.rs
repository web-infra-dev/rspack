use std::sync::Arc;

use rspack_error::Result;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BoxModule, BuildContext, DependencyRef, ModuleIdentifier, NormalModule, SelfModule,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::TaskResult,
};

/// How the graph writer handles the build claim for a resolved dependency edge.
#[derive(Debug)]
pub(super) enum ModuleBuild {
  /// This edge won the claim. Its factory result goes to the build task, and
  /// its parent determines the issuer even if another edge arrives first.
  BuildOwner(ModuleIdentifier),
  /// Another edge claimed this module ID. The graph writer connects this edge
  /// without setting the issuer or scheduling a second build.
  ClaimedByOther(ModuleIdentifier),
  /// A losing NormalModule may have a different user-facing name for the same ID.
  DuplicateNormal(ModuleIdentifier, Option<Box<str>>),
  /// The worker bypassed the registry. The graph writer decides whether to
  /// schedule a build and resolves `SelfModule` directly to its issuer.
  Unclaimed(BoxModule),
}

impl ModuleBuild {
  pub(super) fn claimed_by_other(id: ModuleIdentifier, mut module: BoxModule) -> Self {
    match module.downcast_mut::<NormalModule>() {
      Some(normal) if !normal.custom_request => {
        Self::DuplicateNormal(id, normal.take_user_request())
      }
      _ => Self::ClaimedByOther(id),
    }
  }

  pub(super) fn identifier(&self) -> ModuleIdentifier {
    match self {
      Self::BuildOwner(id) | Self::ClaimedByOther(id) | Self::DuplicateNormal(id, _) => *id,
      Self::Unclaimed(module) => module.identifier(),
    }
  }

  pub(super) fn add_to_graph(
    self,
    context: &mut TaskContext,
    build_context: Arc<BuildContext>,
    original_module_identifier: Option<ModuleIdentifier>,
    dependencies: Vec<DependencyRef>,
    from_unlazy: bool,
  ) -> TaskResult<TaskContext> {
    let module_identifier = self.identifier();
    tracing::trace!("Module created: {module_identifier}");

    // Reuse the issuer for a self reference.
    if matches!(&self, Self::Unclaimed(module) if module.is::<SelfModule>()) {
      let issuer = original_module_identifier.expect("self module should have issuer");

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        issuer,
      )?;

      return Ok(vec![]);
    }

    let graph = &context.artifact.module_graph;
    let exists = graph
      .module_graph_module_by_identifier(&module_identifier)
      .is_some();
    let module = if exists {
      graph.module_by_identifier(&module_identifier)
    } else {
      None
    };
    let built = module.is_some();
    // Without the worker registry, the graph writer identifies duplicate edges.
    let mut edge = match self {
      Self::Unclaimed(module) if exists => Self::claimed_by_other(module_identifier, module),
      edge => edge,
    };
    // A duplicate can arrive before the owner. A built plain request already wins.
    if let Self::DuplicateNormal(id, request) = &mut edge
      && module.is_none_or(|m| {
        m.downcast_ref::<NormalModule>()
          .is_some_and(NormalModule::can_change_user_request)
      })
    {
      context.artifact.record_user_request(*id, request.take());
    }

    if exists {
      // Another edge can reach the writer before the build owner.
      if matches!(edge, Self::BuildOwner(_)) {
        context
          .artifact
          .module_graph
          .module_graph_module_by_identifier_mut(&module_identifier)
          .set_issuer_if_unset(original_module_identifier);
      }

      let requested_ids = if built {
        context
          .artifact
          .module_to_lazy_make
          .requested_forwarded_ids(
            module_identifier,
            &dependencies,
            &context.artifact.module_graph,
          )
      } else {
        context
          .artifact
          .module_to_lazy_make
          .record_pending_forwarded_ids(
            module_identifier,
            &dependencies,
            &context.artifact.module_graph,
          );
        None
      };

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        module_identifier,
      )?;

      let tasks = requested_ids.map_or_else(Vec::new, |forwarded_ids| {
        process_unlazy_dependencies(
          &mut context.artifact.module_to_lazy_make,
          &mut context.artifact.module_graph,
          module_identifier,
          forwarded_ids,
        )
      });

      if from_unlazy && built {
        context
          .artifact
          .affected_modules
          .mark_as_add(&module_identifier);
      }

      return Ok(tasks);
    }

    let mut module_graph_module = ModuleGraphModule::new(module_identifier);
    // Keep the issuer unset until the edge whose factory result is used arrives.
    if matches!(edge, Self::BuildOwner(_) | Self::Unclaimed(_)) {
      module_graph_module.set_issuer_if_unset(original_module_identifier);
    }
    context
      .artifact
      .module_graph
      .add_module_graph_module(module_graph_module);

    context
      .exports_info_artifact
      .new_exports_info(module_identifier);

    context
      .artifact
      .module_to_lazy_make
      .record_pending_forwarded_ids(
        module_identifier,
        &dependencies,
        &context.artifact.module_graph,
      );

    set_resolved_module(
      &mut context.artifact.module_graph,
      original_module_identifier,
      dependencies,
      module_identifier,
    )?;

    tracing::trace!("Module added: {module_identifier}");

    let Self::Unclaimed(module) = edge else {
      return Ok(vec![]);
    };
    Ok(vec![Box::new(BuildTask {
      build_context,
      module,
      module_build_cache: context.module_build_cache.clone(),
      force_build: context.force_build_modules.contains_key(&module_identifier),
    })])
  }
}

fn set_resolved_module(
  module_graph: &mut ModuleGraph,
  original_module_identifier: Option<ModuleIdentifier>,
  dependencies: Vec<DependencyRef>,
  module_identifier: ModuleIdentifier,
) -> Result<()> {
  for dependency in dependencies {
    module_graph.set_resolved_module(
      original_module_identifier,
      *dependency.id(),
      module_identifier,
    )?;
    module_graph.add_dependency_ref(dependency);
  }
  Ok(())
}
