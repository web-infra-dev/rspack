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
  let resolve_filter = |target: &ResolvedExportInfoTarget| {
    mg.dependency_by_id(&target.dependency).forwards_this_free()
  };
  let Some(GetTargetResult::Target(target)) = get_target(
    export_info,
    mg,
    exports_info_artifact,
    &resolve_filter,
    &mut Default::default(),
  ) else {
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
