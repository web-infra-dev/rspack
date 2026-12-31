mod fix_issuers;

use rspack_collections::{IdentifierMap, IdentifierSet};
use rustc_hash::FxHashSet as HashSet;

use self::fix_issuers::FixIssuers;
use super::{BuildModuleGraphArtifact, UpdateParam, expand_module_executor_results};
use crate::{BuildDependency, BuildMeta, Compilation, internal};

/// Cutout module graph.
///
/// This toolkit can remove useless module and dependency through `UpdateParam` and
/// do some post-processing on module graph like clean up isolated module.
#[derive(Debug, Default)]
pub struct Cutout {
  fix_issuers: FixIssuers,
}

#[derive(Debug)]
pub struct CutoutResult {
  pub build_dependencies: HashSet<BuildDependency>,
  pub force_build_modules: IdentifierMap<BuildMeta>,
}

impl Cutout {
  /// Cutout artifact, the first step to incrementally update MakeArtifact.
  ///
  /// This step will remove useless module and dependency through `UpdateParam` and return
  /// the dependencyId and original module identifier of breaking point in the module graph.
  /// If we have a module graph like "A -> B -> C -> D", and the modules to remove are C and D,
  /// it will return the dependency of B->C.
  pub fn cutout_artifact(
    &mut self,
    compilation: &Compilation,
    artifact: &mut BuildModuleGraphArtifact,
    params: Vec<UpdateParam>,
  ) -> CutoutResult {
    // the entry dependencies after update module graph
    let mut next_entry_dependencies = HashSet::default();
    // whether to clean up useless entry dependencies
    let mut clean_entry_dependencies = false;
    let mut force_build_modules = IdentifierSet::default();
    let mut force_build_deps = HashSet::default();

    let module_graph = artifact.get_module_graph();

    for item in params {
      match item {
        UpdateParam::BuildEntry(deps) => {
          next_entry_dependencies = deps;
        }
        UpdateParam::BuildEntryAndClean(deps) => {
          next_entry_dependencies = deps;
          clean_entry_dependencies = true;
        }
        UpdateParam::CheckNeedBuild => {
          force_build_modules.extend(
            module_graph
              .modules()
              .filter(|(_, module)| {
                module.need_build_for_incremental(&compilation.value_cache_versions)
              })
              .map(|(_, module)| module.identifier()),
          );
        }
        UpdateParam::ModifiedFiles(files) | UpdateParam::RemovedFiles(files) => {
          for file in files {
            for resource_ids in [
              artifact.file_dependencies.related_resource_ids(&file),
              artifact.context_dependencies.related_resource_ids(&file),
              artifact.missing_dependencies.related_resource_ids(&file),
            ]
            .into_iter()
            .flatten()
            {
              force_build_modules.extend(resource_ids.modules().iter().copied());
              force_build_deps.extend(resource_ids.dependencies());
            }
          }
        }
        UpdateParam::ForceBuildModules(modules) => {
          force_build_modules.extend(modules);
        }
      };
    }

    // Propagate producer invalidation forward to generated module-executor results
    // without rebuilding sibling producers, preserving rebuild locality.
    expand_module_executor_results(module_graph, &mut force_build_modules, false);

    // analyze force_build_module and force_build_deps
    self
      .fix_issuers
      .analyze_force_build_modules(artifact, &force_build_modules);
    self
      .fix_issuers
      .analyze_force_build_dependencies(artifact, &force_build_deps);
    // Preserve previous build meta for force-built modules so a failed rebuild
    // keeps its importing state.
    let force_build_modules: IdentifierMap<BuildMeta> = force_build_modules
      .into_iter()
      .map(|module_identifier| {
        let module = module_graph
          .module_by_identifier(&module_identifier)
          .expect("should have module");
        (module_identifier, *module.build_meta())
      })
      .collect();

    // Entry deps have no parent — their connection is the only edge back to
    // the target. Snapshot those targets before revoke deletes the edge, so
    // `fix_issuers` can still orphan-check them.
    {
      let module_graph = artifact.get_module_graph();
      for dep_id in &force_build_deps {
        if module_graph.get_parent_module(dep_id).is_some()
          || module_graph.get_parent_block(dep_id).is_some()
        {
          continue;
        }
        if let Some(con) = module_graph.connection_by_dependency_id(dep_id) {
          self
            .fix_issuers
            .add_need_check_module(*con.module_identifier());
        }
      }
    }

    let mut build_deps = HashSet::default();

    // do revoke dependencies and collect deps
    for dep_id in force_build_deps {
      build_deps.extend(artifact.revoke_dependency(&dep_id, false));
    }

    // do revoke module and collect deps
    for id in force_build_modules.keys() {
      build_deps.extend(artifact.revoke_module(id));
    }

    let mut entry_dependencies = std::mem::take(&mut artifact.entry_dependencies);
    // remove useless entry dependencies
    if clean_entry_dependencies {
      let module_graph = artifact.get_module_graph();
      let mut remove_entry_dependencies = vec![];
      for dep_id in entry_dependencies.difference(&next_entry_dependencies) {
        // connection may have been deleted by revoke module
        if let Some(con) = module_graph.connection_by_dependency_id(dep_id) {
          // need check if issuer still works
          self
            .fix_issuers
            .add_need_check_module(*con.module_identifier());
        }
        remove_entry_dependencies.push(*dep_id);
      }

      for dep_id in remove_entry_dependencies {
        artifact.revoke_dependency(&dep_id, true);
        entry_dependencies.remove(&dep_id);
      }
    }
    // add entry dependencies
    for dep in next_entry_dependencies.iter() {
      #[expect(
        clippy::set_contains_or_insert,
        reason = "Checking unchanged entry dependencies is faster with contains on rebuilds."
      )]
      if !entry_dependencies.contains(dep) {
        build_deps.insert((*dep, None));
        entry_dependencies.insert(*dep);
      }
    }
    artifact.entry_dependencies = entry_dependencies;

    // only return available build_deps
    let module_graph = artifact.get_module_graph();
    let build_deps = build_deps
      .into_iter()
      .filter(|(dep_id, _)| {
        let Some(dep) = internal::try_dependency_by_id(module_graph, dep_id) else {
          return false;
        };
        dep.as_module_dependency().is_some() || dep.as_context_dependency().is_some()
      })
      .collect();
    CutoutResult {
      build_dependencies: build_deps,
      force_build_modules,
    }
  }

  /// Fix artifact, the last step to incrementally update MakeArtifact.
  pub fn fix_artifact(self, artifact: &mut BuildModuleGraphArtifact) -> IdentifierSet {
    self.fix_issuers.fix_artifact(artifact)
  }
}
