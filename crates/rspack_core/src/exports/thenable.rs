use rspack_intern::Atom;

use crate::{
  ExportProvided, ExportsInfoArtifact, ExportsInfoData, ModuleGraph, TerminalBinding,
  get_terminal_binding,
};

/// Whether awaiting the export `names`, or the exports object if `names` is
/// empty, could call its `then` property with that value as the receiver.
pub fn could_be_thenable(
  exports_info: &ExportsInfoData,
  names: &[Atom],
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> bool {
  let names = [names, &[Atom::from("then")]].concat();
  if matches!(
    exports_info.is_export_provided(exports_info_artifact, &names),
    Some(ExportProvided::NotProvided)
  ) {
    return false;
  }
  let Some(then) = exports_info.get_read_only_export_info_recursive(exports_info_artifact, &names)
  else {
    return true;
  };
  if then.non_callable() {
    return false;
  }
  !matches!(
    get_terminal_binding(then, mg, exports_info_artifact),
    Some(TerminalBinding::ExportInfo(then)) if then.as_data(exports_info_artifact).non_callable()
  )
}
