use rspack_loader_runner::get_scheme;
use rspack_util::fx_hash::FxDashMap;
use smol_str::SmolStr;

use crate::{
  Context, DependencyCategory, DependencyType, FactorizeInfo, ImportPhase, ModuleFactoryCreateData,
  ModuleIdentifier,
};

/// Only completed factorizations are visible. Concurrent misses run independently
/// and still share the existing build claim by module identifier.
pub(super) type FactorizationCache = FxDashMap<FactorizationKey, (ModuleIdentifier, FactorizeInfo)>;

#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) struct FactorizationKey {
  context: Context,
  request: SmolStr,
}

impl FactorizationKey {
  /// Restrict reuse to one factory, phase and resolver. The factory inputs
  /// already contain the effective context and layer for this dependency.
  pub(super) fn new(data: &ModuleFactoryCreateData) -> Option<Self> {
    let dep = &data.dependencies[0];
    let request = data.request.as_str();
    if *dep.dependency_type() != DependencyType::EsmImport
      || *dep.category() != DependencyCategory::Esm
      || dep.get_phase() != ImportPhase::Evaluation
      || dep.get_attributes().is_some()
      || data.resolve_options.is_some() || data.issuer_layer.is_some()
      || request.is_empty() || request.starts_with(['.', '/', '\\', '?', '#'])
      || request.contains(['!', ':'])
      || !get_scheme(data.context.as_str()).is_none()
      // Pure side-effect imports may be deferred independently.
      || !data.dependencies.iter().any(|d| *d.dependency_type() == DependencyType::EsmImportSpecifier)
    {
      return None;
    }
    Some(Self {
      context: data.context.clone(),
      request: request.into(),
    })
  }
}
