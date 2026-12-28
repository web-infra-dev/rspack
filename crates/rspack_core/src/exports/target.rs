use rspack_collections::SsoHashSet;
use rspack_intern::Atom;
use rustc_hash::FxHashSet as HashSet;

use crate::{
  DependencyId, ExportInfo, ExportInfoData, ExportsInfo, ExportsInfoArtifact, ModuleGraph,
  ModuleIdentifier,
};

#[derive(Debug, Hash, Clone, PartialEq, Eq)]
pub enum TerminalBinding {
  ExportInfo(ExportInfo),
  ExportsInfo(ExportsInfo),
}

#[derive(Debug, Clone)]
pub struct UnResolvedExportInfoTarget {
  pub dependency: Option<DependencyId>,
  pub export: Option<Vec<Atom>>,
}

pub type ResolveFilterFnTy<'a> = dyn Fn(&ResolvedExportInfoTarget) -> bool + 'a;

#[derive(Debug)]
pub enum GetTargetResult {
  Target(ResolvedExportInfoTarget),
  Circular,
}

#[derive(Debug)]
pub enum GetTargetWithSourceOrdersResult {
  Target(ResolvedExportInfoTarget, Vec<i32>),
  Circular,
}

#[derive(Clone, Debug, Eq)]
pub struct ResolvedExportInfoTarget {
  pub module: ModuleIdentifier,
  pub export: Option<Vec<Atom>>,
  /// using dependency id to retrieve Connection
  pub dependency: DependencyId,
}

impl PartialEq for ResolvedExportInfoTarget {
  fn eq(&self, other: &Self) -> bool {
    self.module == other.module && self.export == other.export
  }
}

#[derive(Clone, Debug)]
pub enum FindTargetResult {
  NoTarget,
  InvalidTarget(FindTargetResultItem),
  ValidTarget(FindTargetResultItem),
}

#[derive(Clone, Debug)]
pub struct FindTargetResultItem {
  pub module: ModuleIdentifier,
  pub export: Option<Vec<Atom>>,
  pub defer: bool,
}

pub fn get_terminal_binding(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> Option<TerminalBinding> {
  if export_info.terminal_binding() {
    return Some(TerminalBinding::ExportInfo(export_info.id()));
  }
  let Some(GetTargetResult::Target(target)) =
    get_target(export_info, mg, exports_info_artifact, &|_| true)
  else {
    return None;
  };
  let exports_info = exports_info_artifact.get_exports_info(&target.module);
  let Some(export) = target.export else {
    return Some(TerminalBinding::ExportsInfo(exports_info));
  };
  exports_info
    .as_data(exports_info_artifact)
    .get_read_only_export_info_recursive(exports_info_artifact, &export)
    .map(|data| TerminalBinding::ExportInfo(data.id()))
}

pub fn find_target(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  valid_target_module_filter: &impl Fn(&ModuleIdentifier) -> bool,
  visited: &mut HashSet<ExportInfo>,
) -> FindTargetResult {
  if !export_info.target_is_set() || export_info.target().is_empty() {
    return FindTargetResult::NoTarget;
  }
  let max_target = export_info.get_max_target();
  let Some(raw_target) = max_target.values().next() else {
    return FindTargetResult::NoTarget;
  };
  let mut target = FindTargetResultItem {
    module: *raw_target
      .dependency
      .and_then(|dep_id| mg.connection_by_dependency_id(&dep_id))
      .expect("should have connection")
      .module_identifier(),
    export: raw_target.export.clone(),
    defer: raw_target
      .dependency
      .as_ref()
      .map(|dep| {
        let dependency = mg.dependency_by_id(dep);
        dependency.get_phase().is_defer()
      })
      .unwrap_or_default(),
  };
  loop {
    if valid_target_module_filter(&target.module) {
      return FindTargetResult::ValidTarget(target);
    }
    let name = &target.export.as_ref().expect("should have export")[0];
    let exports_info = exports_info_artifact.get_exports_info_data(&target.module);
    let export_info = exports_info.get_export_info_without_mut_module_graph(name);
    let export_info_id = export_info.id();
    if !visited.insert(export_info_id) {
      return FindTargetResult::NoTarget;
    }
    let new_target = find_target(
      &export_info,
      mg,
      exports_info_artifact,
      valid_target_module_filter,
      visited,
    );
    let new_target = match new_target {
      FindTargetResult::NoTarget => return FindTargetResult::InvalidTarget(target),
      FindTargetResult::InvalidTarget(module) => return FindTargetResult::InvalidTarget(module),
      FindTargetResult::ValidTarget(target) => target,
    };
    if target.export.as_ref().map(|item| item.len()) == Some(1) {
      target = new_target;
    } else {
      target = FindTargetResultItem {
        module: new_target.module,
        export: if let Some(export) = new_target.export {
          Some(
            [
              export,
              target
                .export
                .as_ref()
                .and_then(|export| export.get(1..).map(|slice| slice.to_vec()))
                .unwrap_or_default(),
            ]
            .concat(),
          )
        } else {
          target
            .export
            .and_then(|export| export.get(1..).map(|slice| slice.to_vec()))
        },
        defer: new_target.defer,
      }
    }
  }
}

/// Resolve a target with a fresh cycle guard shared by the entire walk.
pub fn get_target(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
) -> Option<GetTargetResult> {
  match get_target_impl::<false>(
    export_info,
    mg,
    exports_info_artifact,
    resolve_filter,
    &mut SsoHashSet::new(),
    false,
  )? {
    GetTargetWithSourceOrdersResult::Target(target, _) => Some(GetTargetResult::Target(target)),
    GetTargetWithSourceOrdersResult::Circular => Some(GetTargetResult::Circular),
  }
}

/// Resolve the module and nested exports info without materializing the path
/// at each hop of an unfiltered, single-name re-export chain.
pub fn get_target_exports_info(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
) -> (Option<ExportsInfo>, Option<ModuleIdentifier>) {
  if !export_info.target_is_set() {
    return (None, None);
  }

  let mut current = export_info;
  let mut visited = SsoHashSet::new();
  while current.target().len() == 1 {
    let target = current.target().values().next().expect("one target");
    let name = match target.export.as_deref() {
      None | Some([]) => None,
      Some([name]) => Some(name),
      Some(_) => break,
    };
    let module = target
      .dependency
      .as_ref()
      .and_then(|dep| mg.module_identifier_by_dependency_id(dep))
      .expect("should have connection");
    let exports = exports_info_artifact.get_exports_info_data(module);
    let Some(name) = name else {
      if visited.contains(&current.id()) {
        return (None, None);
      }
      return (Some(exports.id()), Some(*module));
    };
    let next = exports.get_read_only_export_info(name);
    let terminal = !next.target_is_set() || next.target().is_empty();
    // An implicit re-export needs resolve_target to substitute the requested
    // name in its targets. An implicit terminal has no targets to substitute.
    if !terminal && (next.name().is_none() || next.target().len() > 1) {
      break;
    }
    if !visited.insert(current.id()) {
      return (None, None);
    }
    if terminal {
      // A self-reference can reach the previous snapshot before the name
      // exists. Check the requested name even when next is other_exports_info.
      if visited.contains(&ExportInfo::named(exports.id(), name)) {
        return (None, None);
      }
      return (next.exports_info(), Some(*module));
    }
    current = next;
  }

  let has_prefix = !visited.is_empty();
  let Some(GetTargetWithSourceOrdersResult::Target(target, _)) = get_target_impl::<false>(
    current,
    mg,
    exports_info_artifact,
    &|_| true,
    &mut visited,
    false,
  ) else {
    return (None, None);
  };
  let exports = exports_info_artifact.get_exports_info_data(&target.module);
  // When unwinding a single-name hop, resolve_target checks the returned
  // name again. A conflicting branch can resolve to an already visited name.
  if has_prefix
    && let Some([name, ..]) = target.export.as_deref()
    && visited.contains(&ExportInfo::named(exports.id(), name))
  {
    return (None, None);
  }
  let nested = exports
    .get_nested_exports_info(exports_info_artifact, target.export.as_deref())
    .map(|data| data.id());
  (nested, Some(target.module))
}

pub fn push_dependency_source_orders(mg: &ModuleGraph, dep_id: &DependencyId, out: &mut Vec<i32>) {
  if let Some(order) = mg.dependency_by_id(dep_id).source_order() {
    out.push(order);
  }
  if let Some(meta) = mg.get_dep_meta_if_existing(dep_id) {
    out.extend_from_slice(&meta.source_orders);
  }
}

pub fn get_target_with_source_orders(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
) -> Option<GetTargetWithSourceOrdersResult> {
  get_target_impl::<true>(
    export_info,
    mg,
    exports_info_artifact,
    resolve_filter,
    &mut SsoHashSet::new(),
    true,
  )
}

fn get_target_impl<const TRACK_ORDERS: bool>(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
  already_visited: &mut SsoHashSet<ExportInfo>,
  include_initial_order: bool,
) -> Option<GetTargetWithSourceOrdersResult> {
  if !export_info.target_is_set() || export_info.target().is_empty() {
    return None;
  }
  if !already_visited.insert(export_info.id()) {
    return Some(GetTargetWithSourceOrdersResult::Circular);
  }

  let max_target = export_info.get_max_target();
  let mut values = max_target.values().map(|item| UnResolvedExportInfoTarget {
    dependency: item.dependency,
    export: item.export.clone(),
  });
  let mut target = resolve_target::<TRACK_ORDERS>(
    values.next()?,
    already_visited,
    resolve_filter,
    mg,
    exports_info_artifact,
    include_initial_order,
  );

  if let Some(GetTargetWithSourceOrdersResult::Target(target, orders)) = &mut target {
    for val in values {
      let resolved_target = resolve_target::<TRACK_ORDERS>(
        val,
        already_visited,
        resolve_filter,
        mg,
        exports_info_artifact,
        include_initial_order,
      );
      let Some(GetTargetWithSourceOrdersResult::Target(resolved_target, resolved_orders)) =
        resolved_target
      else {
        return resolved_target;
      };
      if &resolved_target != target {
        return None;
      }
      if TRACK_ORDERS && resolved_orders < *orders {
        *orders = resolved_orders;
      }
    }
  }

  target
}

fn resolve_target<const TRACK_ORDERS: bool>(
  input_target: UnResolvedExportInfoTarget,
  already_visited: &mut SsoHashSet<ExportInfo>,
  resolve_filter: &ResolveFilterFnTy<'_>,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  include_initial_order: bool,
) -> Option<GetTargetWithSourceOrdersResult> {
  let mut target = ResolvedExportInfoTarget {
    module: *input_target
      .dependency
      .and_then(|dep_id| mg.connection_by_dependency_id(&dep_id))
      .expect("should have connection")
      .module_identifier(),
    export: input_target.export,
    dependency: input_target.dependency.expect("should have dependency"),
  };
  let mut source_orders = Vec::new();
  if TRACK_ORDERS && include_initial_order {
    push_dependency_source_orders(mg, &target.dependency, &mut source_orders);
  }
  if target.export.is_none() || !resolve_filter(&target) {
    return Some(GetTargetWithSourceOrdersResult::Target(
      target,
      source_orders,
    ));
  }
  loop {
    let Some(name) = target.export.as_ref().and_then(|exports| exports.first()) else {
      return Some(GetTargetWithSourceOrdersResult::Target(
        target,
        source_orders,
      ));
    };

    let exports_info = exports_info_artifact.get_exports_info_data(&target.module);
    let maybe_export_info = exports_info.get_export_info_without_mut_module_graph(name);
    let maybe_export_info_id = maybe_export_info.id();
    if already_visited.contains(&maybe_export_info_id) {
      return Some(GetTargetWithSourceOrdersResult::Circular);
    }
    let new_target = get_target_impl::<TRACK_ORDERS>(
      &maybe_export_info,
      mg,
      exports_info_artifact,
      resolve_filter,
      already_visited,
      true,
    );

    match new_target {
      Some(GetTargetWithSourceOrdersResult::Circular) => {
        return Some(GetTargetWithSourceOrdersResult::Circular);
      }
      None => {
        return Some(GetTargetWithSourceOrdersResult::Target(
          target,
          source_orders,
        ));
      }
      Some(GetTargetWithSourceOrdersResult::Target(t, t_orders)) => {
        if TRACK_ORDERS {
          source_orders.extend_from_slice(&t_orders);
        }
        // SAFETY: if the target.exports is None, program will not reach here
        let target_exports = target.export.as_ref().expect("should have exports");
        if target_exports.len() == 1 {
          target = t;
          if target.export.is_none() {
            return Some(GetTargetWithSourceOrdersResult::Target(
              target,
              source_orders,
            ));
          }
        } else {
          target.module = t.module;
          target.dependency = t.dependency;
          target.export = if let Some(mut exports) = t.export {
            exports.extend_from_slice(&target_exports[1..]);
            Some(exports)
          } else {
            Some(target_exports[1..].to_vec())
          }
        }
      }
    }
    if !resolve_filter(&target) {
      return Some(GetTargetWithSourceOrdersResult::Target(
        target,
        source_orders,
      ));
    }
    already_visited.insert(maybe_export_info_id);
  }
}

pub fn can_move_target(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
) -> Option<ResolvedExportInfoTarget> {
  can_move_target_impl::<false>(export_info, mg, exports_info_artifact, resolve_filter)
    .map(|(target, _)| target)
}

pub fn can_move_target_with_source_orders(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
) -> Option<(ResolvedExportInfoTarget, Vec<i32>)> {
  can_move_target_impl::<true>(export_info, mg, exports_info_artifact, resolve_filter)
}

fn can_move_target_impl<const TRACK_ORDERS: bool>(
  export_info: &ExportInfoData,
  mg: &ModuleGraph,
  exports_info_artifact: &ExportsInfoArtifact,
  resolve_filter: &ResolveFilterFnTy<'_>,
) -> Option<(ResolvedExportInfoTarget, Vec<i32>)> {
  let Some(GetTargetWithSourceOrdersResult::Target(target, source_orders)) =
    get_target_impl::<TRACK_ORDERS>(
      export_info,
      mg,
      exports_info_artifact,
      resolve_filter,
      &mut SsoHashSet::new(),
      false,
    )
  else {
    return None;
  };
  let max_target = export_info.get_max_target();
  let original_target = max_target
    .values()
    .next()
    .expect("should have export info target"); // refer https://github.com/webpack/webpack/blob/ac7e531436b0d47cd88451f497cdfd0dad41535d/lib/ExportsInfo.js#L1388-L1394
  if original_target.dependency.as_ref() == Some(&target.dependency)
    && original_target.export == target.export
  {
    return None;
  }
  Some((target, source_orders))
}
