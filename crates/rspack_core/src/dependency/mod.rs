mod cached_const_dependency;
mod const_dependency;
mod context_dependency;
mod context_element_dependency;
mod dependency_category;
mod dependency_id;
mod dependency_location;
mod dependency_state;
mod dependency_template;
mod dependency_trait;
mod dependency_type;
mod entry;
mod loader_import;
mod module_dependency;
mod runtime_requirements_dependency;
mod static_exports_dependency;

use std::sync::Arc;

pub use cached_const_dependency::{
  CachedConstDependency, CachedConstDependencyPlace, CachedConstDependencyTemplate,
};
pub use const_dependency::{ConstDependency, ConstDependencyTemplate};
pub use context_dependency::{AsContextDependency, ContextDependency};
pub use context_element_dependency::ContextElementDependency;
pub use dependency_category::DependencyCategory;
pub use dependency_id::*;
pub use dependency_location::*;
pub use dependency_state::*;
pub use dependency_template::*;
pub use dependency_trait::*;
pub use dependency_type::DependencyType;
pub use entry::*;
use itertools::Itertools;
pub use loader_import::*;
pub use module_dependency::*;
use rspack_cacheable::{
  cacheable,
  with::{AsPreset, AsVec},
};
use rspack_intern::Atom;
pub use runtime_requirements_dependency::{
  CodeGenerationRuntimeRequirementsWrite, RuntimeRequirementsDependency,
  RuntimeRequirementsDependencyTemplate, RuntimeRequirementsDependencyWriteOperation,
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
pub use static_exports_dependency::{StaticExportsDependency, StaticExportsSpec};

use crate::{
  ConnectionState, EvaluatedInlinableValue, ExportProvided, ExportsInfoArtifact, ExportsInfoData,
  ExportsType, ModuleGraph, ModuleGraphCacheArtifact, ModuleGraphConnection, ModuleIdentifier,
  ReferencedExport, RuntimeSpec, SideEffectsStateArtifact, create_exports_object_referenced,
};

#[derive(Debug, Default)]
pub struct ExportSpec {
  pub name: Atom,
  pub export: Option<Nullable<Vec<Atom>>>,
  pub exports: Option<Vec<ExportNameOrSpec>>,
  pub can_mangle: Option<bool>,
  pub terminal_binding: Option<bool>,
  pub priority: Option<u8>,
  pub hidden: Option<bool>,
  pub from: Option<ModuleGraphConnection>,
  pub from_export: Option<ModuleGraphConnection>,
  pub inlinable: Option<EvaluatedInlinableValue>,
  /// The export is a fake namespace object of a non-ESM module, whose `default` property is the
  /// exports object of that module itself.
  pub default_points_to_self: Option<bool>,
  pub this_free: Option<bool>,
}

#[derive(Debug)]
pub enum Nullable<T> {
  Null,
  Value(T),
}

impl ExportSpec {}

#[derive(Debug)]
pub enum ExportNameOrSpec {
  String(Atom),
  ExportSpec(ExportSpec),
}

impl Default for ExportNameOrSpec {
  fn default() -> Self {
    Self::String(Atom::default())
  }
}

#[derive(Debug, Default)]
pub enum ExportsOfExportsSpec {
  UnknownExports,
  #[default]
  NoExports,
  Names(Vec<ExportNameOrSpec>),
  /// A single simple export stored inline to avoid a temporary `Vec` allocation.
  Single {
    name: Atom,
    inlinable: Option<EvaluatedInlinableValue>,
    this_free: bool,
  },
}

#[derive(Debug, Default)]
#[allow(unused)]
pub struct ExportsSpec {
  pub exports: ExportsOfExportsSpec,
  pub priority: Option<u8>,
  pub can_mangle: Option<bool>,
  pub terminal_binding: Option<bool>,
  pub from: Option<ModuleGraphConnection>,
  pub dependencies: Option<Vec<ModuleIdentifier>>,
  pub hide_export: Option<FxHashSet<Atom>>,
  pub exclude_exports: Option<FxHashSet<Atom>>,
}

impl ExportsSpec {
  pub fn has_nested_exports(&self) -> bool {
    match &self.exports {
      ExportsOfExportsSpec::UnknownExports => false,
      ExportsOfExportsSpec::NoExports => false,
      ExportsOfExportsSpec::Names(exports) => exports.iter().any(|name| match name {
        ExportNameOrSpec::String(_) => false,
        ExportNameOrSpec::ExportSpec(spec) => spec.exports.is_some(),
      }),
      ExportsOfExportsSpec::Single { .. } => false,
    }
  }
}

pub trait DependencyConditionFn: Sync + Send {
  fn get_connection_state(
    &self,
    conn: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState;

  fn is_connection_active(
    &self,
    conn: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    module_graph: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    self
      .get_connection_state(
        conn,
        runtime,
        module_graph,
        module_graph_cache,
        side_effects_state_artifact,
        exports_info_artifact,
      )
      .is_true()
  }
}

#[derive(Clone)]
pub struct DependencyCondition(Arc<dyn DependencyConditionFn>);

impl DependencyCondition {
  pub fn new(f: impl DependencyConditionFn + 'static) -> Self {
    Self(Arc::new(f))
  }

  pub fn ptr_eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0)
  }

  pub fn get_connection_state(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    mg: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> ConnectionState {
    self.0.get_connection_state(
      connection,
      runtime,
      mg,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }

  pub fn is_connection_active(
    &self,
    connection: &ModuleGraphConnection,
    runtime: Option<&RuntimeSpec>,
    mg: &ModuleGraph,
    module_graph_cache: &ModuleGraphCacheArtifact,
    side_effects_state_artifact: &SideEffectsStateArtifact,
    exports_info_artifact: &ExportsInfoArtifact,
  ) -> bool {
    self.0.is_connection_active(
      connection,
      runtime,
      mg,
      module_graph_cache,
      side_effects_state_artifact,
      exports_info_artifact,
    )
  }
}

impl std::fmt::Debug for DependencyCondition {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "DependencyCondition(...)")
  }
}

/// Boxed to keep optional import attributes small in dependency structs.
#[rspack_cacheable::cacheable]
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct ImportAttributes(Box<FxHashMap<String, String>>);

impl FromIterator<(String, String)> for ImportAttributes {
  fn from_iter<T: IntoIterator<Item = (String, String)>>(iter: T) -> Self {
    Self(Box::new(FxHashMap::from_iter(iter)))
  }
}

impl ImportAttributes {
  pub fn get(&self, k: &str) -> Option<&str> {
    self.0.get(k).map(|v| v.as_str())
  }

  pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
    self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
  }

  pub fn insert(&mut self, k: String, v: String) -> Option<String> {
    self.0.insert(k, v)
  }
}

#[rspack_cacheable::cacheable]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ImportPhase {
  #[default]
  Evaluation,
  Source,
  Defer,
}

impl ImportPhase {
  pub fn is_defer(&self) -> bool {
    matches!(self, ImportPhase::Defer)
  }

  pub fn is_source(&self) -> bool {
    matches!(self, ImportPhase::Source)
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      ImportPhase::Evaluation => "evaluation",
      ImportPhase::Source => "source",
      ImportPhase::Defer => "defer",
    }
  }
}

impl From<swc_core::ecma::ast::ImportPhase> for ImportPhase {
  fn from(phase: swc_core::ecma::ast::ImportPhase) -> Self {
    match phase {
      swc_core::ecma::ast::ImportPhase::Evaluation => Self::Evaluation,
      swc_core::ecma::ast::ImportPhase::Source => Self::Source,
      swc_core::ecma::ast::ImportPhase::Defer => Self::Defer,
    }
  }
}

#[cacheable]
#[derive(Debug, Clone)]
pub struct ReferencedSpecifier {
  #[cacheable(with=AsVec<AsPreset>)]
  pub names: Vec<Atom>,
  pub is_call: bool,
  pub namespace_object_as_context: bool,
}

impl ReferencedSpecifier {
  pub fn new(names: Vec<Atom>) -> Self {
    Self {
      names,
      is_call: false,
      namespace_object_as_context: false,
    }
  }

  pub fn new_call(names: Vec<Atom>, namespace_object_as_context: bool) -> Self {
    Self {
      names,
      is_call: true,
      namespace_object_as_context,
    }
  }

  pub fn to_identifier_string(&self) -> String {
    let names = self.names.iter().join(".");
    match (self.is_call, self.namespace_object_as_context) {
      (true, true) => format!("*.{names}()"),
      (true, false) => format!("{names}()"),
      (false, _) => names,
    }
  }
}

/// Whether a member call `receiver.method()` should reference `receiver` as a whole
/// rather than only `receiver.method`.
///
/// If the module is not known to provide the last name, the method probably comes from
/// the receiver's prototype, so the receiver value itself must be kept:
///
/// ```js
/// import arr from "./array.json";
/// arr.map(fn);          // `map` is not provided -> reference the whole JSON
///
/// import obj from "./object.json";
/// obj.list.includes(x); // `includes` is not provided -> reference `list`
///
/// import lib from "./lib.cjs";
/// lib.used();           // `used` is provided -> reference only `used`
/// ```
pub fn should_reference_call_receiver(
  names: &[Atom],
  exports_type: ExportsType,
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
) -> bool {
  (names.len() > 1 || !matches!(exports_type, ExportsType::Namespace))
    && !matches!(
      exports_info.is_export_provided(exports_info_artifact, names),
      Some(ExportProvided::Provided)
    )
}

/// A fulfilled import promise observes a namespace's `then` export, even when
/// the import result is destructured into an empty pattern. A callable `then`
/// also receives the namespace as its receiver, so keep it intact unless the
/// export is known to be absent.
pub fn create_dynamic_import_referenced_exports(
  referenced_specifiers: &[ReferencedSpecifier],
  exports_type: ExportsType,
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
) -> Vec<ReferencedExport> {
  if referenced_specifiers.is_empty()
    && !matches!(
      exports_info
        .get_read_only_export_info(&Atom::from("then"))
        .provided(),
      Some(ExportProvided::NotProvided)
    )
  {
    return create_exports_object_referenced();
  }
  create_referenced_exports_by_referenced_specifiers(
    referenced_specifiers,
    exports_type,
    exports_info_artifact,
    exports_info,
  )
}

pub fn create_referenced_exports_by_referenced_specifiers(
  referenced_specifiers: &[ReferencedSpecifier],
  exports_type: ExportsType,
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
) -> Vec<ReferencedExport> {
  create_referenced_exports_impl(
    referenced_specifiers,
    exports_type,
    exports_info_artifact,
    exports_info,
    true,
  )
}

/// `require()` returns `module.exports` as is, so unlike an import, `default` is
/// an ordinary property of the exports object and must not be unwrapped:
///
/// ```js
/// const lib = require("./lib.cjs");
/// lib.default.a; // reference `default.a`, not `a`
/// ```
pub fn create_require_referenced_exports(
  referenced_specifiers: &[ReferencedSpecifier],
  exports_type: ExportsType,
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
) -> Vec<ReferencedExport> {
  create_referenced_exports_impl(
    referenced_specifiers,
    exports_type,
    exports_info_artifact,
    exports_info,
    false,
  )
}

fn create_referenced_exports_impl(
  referenced_specifiers: &[ReferencedSpecifier],
  exports_type: ExportsType,
  exports_info_artifact: &ExportsInfoArtifact,
  exports_info: &ExportsInfoData,
  default_interop: bool,
) -> Vec<ReferencedExport> {
  let mut refs = vec![];
  for ReferencedSpecifier {
    names,
    is_call,
    namespace_object_as_context,
  } in referenced_specifiers
  {
    let mut names = names.as_slice();

    if default_interop
      && let Some(id) = names.first()
      && id == "default"
    {
      match exports_type {
        ExportsType::DefaultOnly | ExportsType::DefaultWithNamed => {
          if names.len() == 1 {
            return create_exports_object_referenced();
          }
          names = &names[1..];
        }
        ExportsType::Dynamic => {
          return create_exports_object_referenced();
        }
        _ => {}
      }
    }

    if *is_call
      && (*namespace_object_as_context
        || should_reference_call_receiver(names, exports_type, exports_info_artifact, exports_info))
    {
      names = &names[..names.len().saturating_sub(1)];
      if names.is_empty() {
        return create_exports_object_referenced();
      }
    }
    refs.push(
      ReferencedExport::from(names)
        .with_can_mangle(false)
        .with_can_inline(false),
    );
  }
  refs
}
