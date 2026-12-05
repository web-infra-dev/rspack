use rspack_core::{
  BuildMetaExportsType, Compilation, Dependency, DependencyId, ExportProvided, ExportsInfoArtifact,
  GetTargetResult, Module, ModuleGraph, ModuleGraphConnection, ModuleIdentifier,
  ResolvedExportInfoTarget, RuntimeCondition, RuntimeSpec, UsageState, UsedByExports,
  UsedByExportsCondition, filter_runtime, get_target,
};

use crate::{Atom, dependency::ESMImportSpecifierDependency};

pub mod plugin;
pub mod state;

fn module_has_side_effects_free_export(
  module_graph: &ModuleGraph,
  module_identifier: &ModuleIdentifier,
  atom: &Atom,
) -> Option<bool> {
  let module = module_graph.module_by_identifier(module_identifier)?;
  let build_info = module.build_info();
  let side_effects_free = build_info.side_effects_free.as_ref()?;
  Some(side_effects_free.contains(atom))
}

pub fn deferred_pure_check_is_impure(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  dep_id: &DependencyId,
  atom: &Atom,
) -> bool {
  let Some(ref_module) = module_graph.module_identifier_by_dependency_id(dep_id) else {
    return true;
  };

  let target_exports_info = exports_info_artifact.get_exports_info_data(ref_module);
  let target_export_info = target_exports_info.get_export_info_without_mut_module_graph(atom);
  let resolve_filter = |_: &ResolvedExportInfoTarget| true;

  let (ref_module_id, resolved_atom) = if let Some(GetTargetResult::Target(target)) = get_target(
    &target_export_info,
    module_graph,
    exports_info_artifact,
    &resolve_filter,
    &mut Default::default(),
  ) {
    let atom = if target.module == *ref_module {
      Some(atom.clone())
    } else {
      target
        .export
        .as_ref()
        .and_then(|export| export.first().cloned())
    };
    (target.module, atom)
  } else {
    (*ref_module, Some(atom.clone()))
  };

  if let Some(resolved_atom) = resolved_atom.as_ref()
    && let Some(side_effects_free) =
      module_has_side_effects_free_export(module_graph, &ref_module_id, resolved_atom)
  {
    return !side_effects_free;
  }

  if let Some(resolved_module) = module_graph.get_resolved_module(dep_id)
    && resolved_module != &ref_module_id
    && let Some(side_effects_free) =
      module_has_side_effects_free_export(module_graph, resolved_module, atom)
  {
    return !side_effects_free;
  }

  true
}

pub fn has_impure_deferred_pure_checks(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  used_by_exports: &UsedByExports,
) -> bool {
  used_by_exports
    .deferred_pure_checks()
    .iter()
    .any(|deferred_check| {
      deferred_pure_check_is_impure(
        module_graph,
        exports_info_artifact,
        &deferred_check.dep_id,
        &deferred_check.atom,
      )
    })
}

fn is_esm_namespace_module(module: &dyn Module) -> bool {
  matches!(
    module.build_meta().exports_type(),
    BuildMetaExportsType::Namespace | BuildMetaExportsType::Flagged
  ) && module.as_external_module().is_none()
}

pub fn ns_member_dep_is_impure(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  dep_id: &DependencyId,
) -> bool {
  let Some(dep) = module_graph
    .dependency_by_id(dep_id)
    .downcast_ref::<ESMImportSpecifierDependency>()
  else {
    return true;
  };
  if dep.get_phase().is_defer() {
    return true;
  }

  let Some(ref_module_id) = module_graph.module_identifier_by_dependency_id(dep_id) else {
    return true;
  };
  let Some(ref_module) = module_graph.module_by_identifier(ref_module_id) else {
    return true;
  };
  if !is_esm_namespace_module(ref_module.as_ref()) {
    return true;
  }

  match dep.get_ids(module_graph) {
    // SideEffectsFlagPlugin may redirect `ns.sub` (`export * as sub from "./sub.mjs"`)
    // directly to `./sub.mjs` with empty `ids`.
    [] => false,
    [atom] => {
      if atom == "__esModule" {
        return false;
      }
      let exports_info = exports_info_artifact.get_exports_info_data(ref_module_id);
      let export_info = exports_info.get_read_only_export_info(atom);
      if matches!(export_info.provided(), Some(ExportProvided::Unknown) | None) {
        return true;
      }
      // Follow named re-exports (e.g. ESM `export { bar } from "./cjs"`) to check the target.
      if export_info.target_is_set() && !export_info.target().is_empty() {
        let Some(GetTargetResult::Target(target)) = get_target(
          export_info,
          module_graph,
          exports_info_artifact,
          &|_| true,
          &mut Default::default(),
        ) else {
          return true;
        };
        let Some(target_module) = module_graph.module_by_identifier(&target.module) else {
          return true;
        };
        if !is_esm_namespace_module(target_module.as_ref()) {
          return true;
        }
        match target.export.as_deref() {
          None | Some([]) => {}
          Some([target_atom]) if target_atom != "__esModule" => {
            let target_exports_info = exports_info_artifact.get_exports_info_data(&target.module);
            let target_export_info = target_exports_info.get_read_only_export_info(target_atom);
            if matches!(
              target_export_info.provided(),
              Some(ExportProvided::Unknown) | None
            ) || (target_export_info.target_is_set() && !target_export_info.target().is_empty())
            {
              return true;
            }
          }
          Some([_]) => {}
          Some(_) => return true,
        }
      }
      false
    }
    _ => true,
  }
}

pub fn has_impure_ns_member_deps(
  module_graph: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  used_by_exports: &UsedByExports,
) -> bool {
  match used_by_exports.condition() {
    UsedByExportsCondition::NsMember { ns_deps, .. } => ns_deps
      .iter()
      .any(|dep_id| ns_member_dep_is_impure(module_graph, exports_info_artifact, dep_id)),
    _ => false,
  }
}

pub(crate) fn runtime_condition_used_by_exports(
  compilation: &Compilation,
  module_identifier: &ModuleIdentifier,
  runtime: Option<&RuntimeSpec>,
  used_by_exports: Option<&UsedByExports>,
) -> RuntimeCondition {
  let Some(used_by_exports) = used_by_exports else {
    return RuntimeCondition::Boolean(true);
  };

  let module_graph = compilation.get_module_graph();
  if has_impure_deferred_pure_checks(
    module_graph,
    &compilation.exports_info_artifact,
    used_by_exports,
  ) || has_impure_ns_member_deps(
    module_graph,
    &compilation.exports_info_artifact,
    used_by_exports,
  ) {
    return RuntimeCondition::Boolean(true);
  }

  match used_by_exports.condition() {
    UsedByExportsCondition::Bool(used) => RuntimeCondition::Boolean(*used),
    UsedByExportsCondition::Set(used_by_exports)
    | UsedByExportsCondition::NsMember {
      exports: used_by_exports,
      ..
    } => {
      if used_by_exports.is_empty() {
        return RuntimeCondition::Boolean(false);
      }
      let exports_info = compilation
        .exports_info_artifact
        .get_exports_info_data(module_identifier);
      filter_runtime(runtime, |cur_runtime| {
        used_by_exports.iter().any(|name| {
          exports_info.get_used(
            &compilation.exports_info_artifact,
            std::slice::from_ref(name),
            cur_runtime,
          ) != UsageState::Unused
        })
      })
    }
  }
}

pub fn connection_active_used_by_exports(
  connection: &ModuleGraphConnection,
  runtime: Option<&RuntimeSpec>,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  used_by_exports: Option<&UsedByExports>,
) -> bool {
  let Some(used_by_exports) = used_by_exports.as_ref() else {
    return true;
  };
  if has_impure_deferred_pure_checks(mg, exports_info_artifact, used_by_exports)
    || has_impure_ns_member_deps(mg, exports_info_artifact, used_by_exports)
  {
    return true;
  }
  let used_by_exports = match used_by_exports.condition() {
    UsedByExportsCondition::Set(used_by_exports)
    | UsedByExportsCondition::NsMember {
      exports: used_by_exports,
      ..
    } => used_by_exports,
    UsedByExportsCondition::Bool(used) => return *used,
  };
  if used_by_exports.is_empty() {
    return false;
  }
  let module_identifier = mg
    .get_parent_module(&connection.dependency_id)
    .expect("should have parent module");
  let exports_info = exports_info_artifact.get_exports_info_data(module_identifier);
  used_by_exports.iter().any(|name| {
    exports_info
      .named_exports(name)
      .unwrap_or_else(|| exports_info.other_exports_info())
      .get_used(runtime)
      != UsageState::Unused
  })
}
