use rspack_intern::Atom;

use crate::{
  ExportNameOrSpec, ExportsInfoArtifact, ExportsInfoData, ExportsOfExportsSpec, ExportsSpec,
  GetTargetResult, ModuleGraph, get_target,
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
  let Some(GetTargetResult::Target(target)) = get_target(
    export_info,
    mg,
    exports_info_artifact,
    &|_| true,
    &mut Default::default(),
  ) else {
    return false;
  };
  target.export.as_deref().is_some_and(|names| {
    exports_info_artifact
      .get_exports_info_data(&target.module)
      .get_read_only_export_info_recursive(exports_info_artifact, names)
      .is_some_and(|export_info| export_info.this_free())
  })
}

pub fn clear_this_free(exports_spec: &mut ExportsSpec) {
  if let ExportsOfExportsSpec::Names(names) = &mut exports_spec.exports {
    for name in names {
      if let ExportNameOrSpec::ExportSpec(spec) = name {
        spec.this_free = None;
      }
    }
  }
}
