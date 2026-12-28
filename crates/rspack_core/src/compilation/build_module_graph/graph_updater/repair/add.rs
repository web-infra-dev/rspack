use std::sync::Arc;

use rspack_error::Result;

use super::{TaskContext, build::BuildTask, lazy::process_unlazy_dependencies};
use crate::{
  BoxModule, BuildContext, DependencyRef, Module, ModuleIdentifier, NormalModule, SelfModule,
  module_graph::{ModuleGraph, ModuleGraphModule},
  utils::task_loop::TaskResult,
};

#[derive(Debug)]
pub(super) enum NormalModuleUserRequest {
  NotNormal,
  Normal(Option<Box<str>>),
}

impl NormalModuleUserRequest {
  pub(super) fn from_module(module: &dyn Module) -> Self {
    match module.downcast_ref::<NormalModule>() {
      Some(normal_module) => Self::Normal(normal_module.user_request_override()),
      None => Self::NotNormal,
    }
  }
}

/// How the graph writer handles the build claim for a resolved dependency edge.
#[derive(Debug)]
pub(super) enum ModuleBuild {
  /// This edge won the claim. Its factory result goes to the build task, and
  /// its parent determines the issuer even if another edge arrives first.
  BuildOwner {
    id: ModuleIdentifier,
    user_request: NormalModuleUserRequest,
  },
  /// Another edge claimed this module ID. The graph writer connects this edge
  /// without setting the issuer or scheduling a second build.
  ClaimedByOther {
    id: ModuleIdentifier,
    user_request: NormalModuleUserRequest,
  },
  /// The worker bypassed the registry. The graph writer decides whether to
  /// schedule a build and resolves `SelfModule` directly to its issuer.
  Unclaimed(BoxModule),
}

impl ModuleBuild {
  pub(super) fn identifier(&self) -> ModuleIdentifier {
    match self {
      Self::BuildOwner { id, .. } | Self::ClaimedByOther { id, .. } => *id,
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
    let owner_dep_id = *dependencies[0].id();
    tracing::trace!("Module created: {module_identifier}");

    // Reuse the issuer for a self reference.
    if matches!(&self, Self::Unclaimed(module) if module.is::<SelfModule>()) {
      let issuer = original_module_identifier.expect("self module should have issuer");
      context
        .artifact
        .record_non_normal_factorization(owner_dep_id);

      set_resolved_module(
        &mut context.artifact.module_graph,
        original_module_identifier,
        dependencies,
        issuer,
      )?;

      return Ok(vec![]);
    }

    let (is_build_owner, is_claimed_by_other, user_request, unclaimed_module) = match self {
      Self::BuildOwner { user_request, .. } => (true, false, user_request, None),
      Self::ClaimedByOther { user_request, .. } => (false, true, user_request, None),
      Self::Unclaimed(module) => {
        let user_request = NormalModuleUserRequest::from_module(module.as_ref());
        (false, false, user_request, Some(module))
      }
    };

    let added_normal_request = match user_request {
      NormalModuleUserRequest::Normal(user_request) => {
        let is_override = user_request.is_some();
        let first_override_for_module = context.artifact.record_normal_module_user_request(
          owner_dep_id,
          module_identifier,
          user_request,
        );
        Some((is_override, first_override_for_module))
      }
      NormalModuleUserRequest::NotNormal => {
        if context
          .artifact
          .has_normal_module_user_request_override(&module_identifier)
          || context
            .artifact
            .module_graph
            .module_by_identifier(&module_identifier)
            .is_some_and(|module| module.is::<NormalModule>())
        {
          context
            .artifact
            .record_non_normal_factorization(owner_dep_id);
        }
        None
      }
    };

    // Another dependency may already have added this module.
    if context
      .artifact
      .module_graph
      .module_graph_module_by_identifier(&module_identifier)
      .is_some()
    {
      // Another edge can reach the writer before the build owner.
      if is_build_owner {
        context
          .artifact
          .module_graph
          .module_graph_module_by_identifier_mut(&module_identifier)
          .set_issuer_if_unset(original_module_identifier);
      }

      let built = context
        .artifact
        .module_graph
        .module_by_identifier(&module_identifier)
        .is_some();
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

      if built && let Some((is_override, first_override_for_module)) = added_normal_request {
        context.artifact.reconcile_normal_module_on_add(
          &module_identifier,
          &owner_dep_id,
          is_override,
          first_override_for_module,
        );
      }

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
    if !is_claimed_by_other {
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

    let Some(module) = unclaimed_module else {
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
