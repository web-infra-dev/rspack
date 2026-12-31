use std::sync::Arc;

use rspack_collections::IdentifierDashSet;
use rspack_error::Diagnostic;
use rspack_sources::BoxSource;
use smallvec::SmallVec;

use super::{
  TaskContext,
  add::ModuleBuild,
  build::BuildTask,
  factorization_cache::{FactorizationCache, FactorizationKey},
};
use crate::{
  BoxModule, BuildContext, Context, DependencyRef, FactorizeInfo, ImportPhase, ModuleFactory,
  ModuleFactoryCreateData, ModuleIdentifier, ModuleLayer, NormalModule, Resolve, SelfModule,
  compilation::build_module_graph::module_build_cache::ModuleBuildCache,
  dependency::DependencyType,
  utils::task_loop::{Task, TaskResult, TaskType},
};

#[derive(Debug)]
pub struct FactorizeTask {
  pub(crate) module_build_registry: Option<Arc<ModuleBuildRegistry>>,
  pub build_context: Arc<BuildContext>,
  pub module_factory: Arc<dyn ModuleFactory>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  pub original_module_source: Option<BoxSource>,
  pub original_module_context: Option<Context>,
  pub issuer: Option<Arc<str>>,
  pub issuer_layer: Option<ModuleLayer>,
  pub dependencies: Vec<DependencyRef>,
  pub resolve_options: Option<Arc<Resolve>>,
  pub from_unlazy: bool,
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Background
  }
  async fn background_run(self: Box<Self>) -> TaskResult<TaskContext> {
    // Error and result are not mutually exclusive in webpack module factorization.
    // Rspack puts results that need to be shared in both error and ok in [ModuleFactoryCreateData].
    let mut create_data = ModuleFactoryCreateData::new(
      self.build_context,
      self.resolve_options,
      self.original_module_context,
      self.dependencies,
      self.issuer,
      self.original_module_identifier,
      self.issuer_layer,
    );
    let cache = self
      .module_build_registry
      .as_ref()
      .filter(|_| !self.from_unlazy)
      .and_then(|registry| {
        FactorizationKey::new(&create_data).map(|key| (&registry.completed, key))
      })
      .filter(|_| self.module_factory.can_reuse_esm_imports());
    if let Some((entries, key)) = &cache
      && let Some(entry) = entries.get(key)
    {
      let (id, info) = entry.value();
      let ids = create_data
        .dependencies
        .iter()
        .map(|dep| *dep.id())
        .collect();
      return Ok(vec![Box::new(FactorizeResultTask {
        build_context: create_data.build_context,
        original_module_identifier: self.original_module_identifier,
        outcome: FactorizationOutcome::Resolved(ModuleBuild::ClaimedByOther(*id)),
        dependencies: create_data.dependencies,
        factorize_info: info.for_dependencies(ids),
        from_unlazy: false,
      })]);
    }

    let module = match self.module_factory.create(&mut create_data).await {
      Ok(result) => result.module,
      Err(mut e) => {
        // Wrap source code if available
        if let Some(s) = self.original_module_source {
          let has_source_code = e.src.is_some();
          if !has_source_code {
            e.src = Some(s.source().into_string_lossy().into_owned().into());
          }
        }
        // Bail out if `options.bail` set to `true`,
        // which means 'Fail out on the first error instead of tolerating it.'
        if create_data.compiler_options().bail {
          return Err(e);
        }
        let mut diagnostic = Diagnostic::from(e);
        diagnostic.loc = create_data
          .dependencies
          .iter()
          .filter_map(|dependency| dependency.loc())
          .min();
        create_data.diagnostics.insert(0, diagnostic);
        None
      }
    };

    let (outcome, build_task) =
      FactorizationOutcome::plan_build(module, &create_data, self.module_build_registry.as_deref());
    let mut related_dep_ids = SmallVec::with_capacity(create_data.dependencies.len());
    related_dep_ids.extend(create_data.dependencies.iter().map(|dep| *dep.id()));
    let factorize_info = FactorizeInfo::new(
      create_data.diagnostics,
      related_dep_ids,
      create_data.file_dependencies,
      create_data.context_dependencies,
      create_data.missing_dependencies,
    );
    // Publish after the build claim. Errors and diagnostics belong to the
    // current importer, and deferred edges must keep their own semantics.
    if let Some((entries, key)) = cache
      && create_data.reusable
      && factorize_info.is_success()
      && let FactorizationOutcome::Resolved(
        ModuleBuild::BuildOwner(id) | ModuleBuild::ClaimedByOther(id),
      ) = &outcome
    {
      entries
        .entry(key)
        .or_insert_with(|| (*id, factorize_info.clone()));
    }
    let result = Box::new(FactorizeResultTask {
      build_context: create_data.build_context,
      original_module_identifier: self.original_module_identifier,
      outcome,
      dependencies: create_data.dependencies,
      factorize_info,
      from_unlazy: self.from_unlazy,
    });
    // Publish every edge, including those whose build another worker claimed.
    Ok(match build_task {
      Some(build) => vec![result, Box::new(build)],
      None => vec![result],
    })
  }
}

/// Tracks which module IDs have been claimed by workers building a fresh graph.
#[derive(Debug)]
pub(crate) struct ModuleBuildRegistry {
  claimed_modules: IdentifierDashSet,
  completed: FactorizationCache,
  // Share the cache handle across workers and clone it only for the build owner.
  module_build_cache: Option<ModuleBuildCache>,
}

impl ModuleBuildRegistry {
  pub(super) fn new(module_build_cache: Option<ModuleBuildCache>) -> Self {
    Self {
      claimed_modules: Default::default(),
      completed: Default::default(),
      module_build_cache,
    }
  }

  fn try_claim(&self, id: ModuleIdentifier) -> bool {
    self.claimed_modules.insert(id)
  }
}

#[derive(Debug)]
enum FactorizationOutcome {
  Unresolved,
  Deferred,
  Resolved(ModuleBuild),
}

impl FactorizationOutcome {
  fn plan_build(
    module: Option<BoxModule>,
    data: &ModuleFactoryCreateData,
    registry: Option<&ModuleBuildRegistry>,
  ) -> (Self, Option<BuildTask>) {
    let Some(module) = module else {
      return (Self::Unresolved, None);
    };
    if skip_side_effect_free_esm_import_side_effect_dependencies(&module, &data.dependencies) {
      return (Self::Deferred, None);
    }
    // SelfModule only links back to its issuer. All buildable module types
    // must share the same claim, since factories can return the same ID.
    let Some(registry) = registry.filter(|_| !module.is::<SelfModule>()) else {
      return (Self::Resolved(ModuleBuild::Unclaimed(module)), None);
    };

    // All factory hooks have run. Only the build is scheduled once per ID.
    let id = module.identifier();
    if !registry.try_claim(id) {
      return (Self::Resolved(ModuleBuild::ClaimedByOther(id)), None);
    }
    let build = BuildTask {
      build_context: data.build_context.clone(),
      module,
      module_build_cache: registry.module_build_cache.clone(),
      force_build: false,
    };
    (Self::Resolved(ModuleBuild::BuildOwner(id)), Some(build))
  }
}

#[derive(Debug)]
pub struct FactorizeResultTask {
  pub build_context: Arc<BuildContext>,
  pub original_module_identifier: Option<ModuleIdentifier>,
  outcome: FactorizationOutcome,
  pub dependencies: Vec<DependencyRef>,
  pub factorize_info: FactorizeInfo,
  pub from_unlazy: bool,
}

impl FactorizeResultTask {
  pub fn resolved_module_identifier(&self) -> Option<ModuleIdentifier> {
    match &self.outcome {
      FactorizationOutcome::Resolved(module) => Some(module.identifier()),
      FactorizationOutcome::Unresolved | FactorizationOutcome::Deferred => None,
    }
  }
}

#[async_trait::async_trait]
impl Task<TaskContext> for FactorizeResultTask {
  fn get_task_type(&self) -> TaskType {
    TaskType::Main
  }
  async fn main_run(self: Box<Self>, context: &mut TaskContext) -> TaskResult<TaskContext> {
    let FactorizeResultTask {
      build_context,
      original_module_identifier,
      outcome,
      dependencies,
      factorize_info,
      from_unlazy,
    } = *self;

    let artifact = &mut context.artifact;
    artifact.record_factorization(factorize_info);

    for dep in &dependencies {
      // Some dependencies do not come from the process_dependencies task,
      // so add all dependencies here.
      if context.track_dependency_mutations {
        artifact.affected_dependencies.mark_as_add(dep.id());
      }
      // Clear any previous deferral before the failure path returns; otherwise
      // code generation would suppress the runtime error for a now-missing target.
      artifact
        .get_module_graph_mut()
        .remove_lazy_dependency(dep.id());
    }

    match outcome {
      FactorizationOutcome::Resolved(module) => module.add_to_graph(
        context,
        build_context,
        original_module_identifier,
        dependencies,
        from_unlazy,
      ),
      FactorizationOutcome::Deferred | FactorizationOutcome::Unresolved => {
        tracing::trace!("Module factorization {outcome:?}: {:?}", dependencies[0]);
        let module_graph = artifact.get_module_graph_mut();
        for dep in dependencies {
          if matches!(outcome, FactorizationOutcome::Deferred) {
            module_graph.add_lazy_dependency(*dep.id());
          }
          module_graph.add_dependency_ref(dep);
        }
        Ok(vec![])
      }
    }
  }
}

fn skip_side_effect_free_esm_import_side_effect_dependencies(
  module: &BoxModule,
  dependencies: &[DependencyRef],
) -> bool {
  module.is::<NormalModule>()
    && module.factory_meta().and_then(|meta| meta.side_effect_free) == Some(true)
    && dependencies.iter().all(|dep| {
      dep.dependency_type() == &DependencyType::EsmImport
        && dep.get_phase() == ImportPhase::Evaluation
    })
}
