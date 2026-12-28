use rspack_intern::Atom;

use crate::{
  ExportInfoData, ExportsInfoArtifact, ExportsInfoData, GetTargetResult, ModuleGraph,
  ResolvedExportInfoTarget, get_target,
};

pub fn is_this_free_export(
  exports_info: &ExportsInfoData,
  names: &[Atom],
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  let Some(export_info) =
    exports_info.get_read_only_export_info_recursive(exports_info_artifact, names)
  else {
    return false;
  };
  if export_info.this_free() {
    return true;
  }
  if !export_info.target_is_set() || export_info.target().is_empty() {
    return false;
  }

  // Follow unambiguous named re-exports without cloning the path at each hop.
  // Leave implicit exports and compound paths to the general resolver.
  let mut current = export_info;
  let mut visited = rspack_collections::SsoHashSet::new();
  while current.target().len() == 1 {
    let target = current.target().values().next().expect("one target");
    let (Some(dep), Some([name])) = (target.dependency, target.export.as_deref()) else {
      break;
    };
    if !visited.insert(current.id()) || !mg.dependency_by_id(&dep).forwards_this_free() {
      return false;
    }
    let module = mg
      .module_identifier_by_dependency_id(&dep)
      .expect("should have connection");
    let Some(next) = exports_info_artifact
      .get_exports_info_data(module)
      .named_exports(name)
    else {
      break;
    };
    if !next.target_is_set() || next.target().is_empty() {
      return next.this_free();
    }
    current = next;
  }
  let resolve_filter = |target: &ResolvedExportInfoTarget| {
    mg.dependency_by_id(&target.dependency).forwards_this_free()
  };
  let Some(GetTargetResult::Target(target)) =
    get_target(export_info, mg, exports_info_artifact, &resolve_filter)
  else {
    return false;
  };
  if !resolve_filter(&target) {
    return false;
  }
  let Some(names) = target.export.as_deref() else {
    return false;
  };
  exports_info_artifact
    .get_exports_info_data(&target.module)
    .get_read_only_export_info_recursive(exports_info_artifact, names)
    .is_some_and(ExportInfoData::this_free)
}
