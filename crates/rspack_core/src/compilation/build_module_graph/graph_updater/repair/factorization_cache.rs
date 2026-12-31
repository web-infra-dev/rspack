use rspack_loader_runner::get_scheme;
use rspack_util::fx_hash::{FxDashMap, FxHashMap};

use super::factorize::FactorizeTask;
use crate::{
  Context, DependencyCategory, DependencyType, FactorizePaths, ImportPhase, ModuleIdentifier,
};

/// Borrow the request on lookup. Only a successful miss transfers its factory
/// input string into the cache. Concurrent misses may still run independently.
#[derive(Debug, Default)]
pub(super) struct FactorizationCache(FxDashMap<Context, FxHashMap<String, CachedFactorization>>);

#[derive(Debug, Clone)]
pub(super) struct CachedFactorization {
  pub id: ModuleIdentifier,
  pub paths: FactorizePaths,
}

impl FactorizationCache {
  /// Only ordinary ESM package imports with the default resolver are eligible.
  /// Leave context overrides, layer inheritance and fallback contexts to the factory.
  pub(super) fn key(task: &FactorizeTask) -> Option<(&Context, &str)> {
    let dep = &task.dependencies[0];
    if task.from_unlazy
      || task.resolve_options.is_some()
      || task.issuer_layer.is_some()
      || *dep.dependency_type() != DependencyType::EsmImport
      || *dep.category() != DependencyCategory::Esm
      || dep.get_phase() != ImportPhase::Evaluation
      || dep.get_attributes().is_some()
      || dep.get_layer().is_some()
      || dep.get_context().is_some()
    {
      return None;
    }
    let context = task.original_module_context.as_ref()?;
    let request = dep.as_module_dependency()?.request();
    if request.is_empty() || request.starts_with(['.', '/', '\\', '?', '#'])
      || request.contains(['!', ':'])
      || context.is_empty() || !get_scheme(context.as_str()).is_none()
      // Pure side-effect imports may be deferred independently.
      || !task.dependencies.iter().any(|d| *d.dependency_type() == DependencyType::EsmImportSpecifier)
      || !task.module_factory.can_reuse_esm_imports()
    {
      return None;
    }
    Some((context, request))
  }

  pub(super) fn get(&self, context: &Context, request: &str) -> Option<CachedFactorization> {
    self.0.get(context)?.get(request).cloned()
  }

  pub(super) fn insert(&self, context: Context, request: String, result: CachedFactorization) {
    self
      .0
      .entry(context)
      .or_default()
      .entry(request)
      .or_insert(result);
  }
}
