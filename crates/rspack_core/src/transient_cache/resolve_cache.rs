use std::sync::Arc;

use arc_swap::ArcSwapOption;
use rspack_util::fx_hash::{FxDashMap, FxHashMap};
use tokio::sync::OnceCell;

use crate::{
  Context, DependencyCategory, ModuleIdentifier, ResolveArgs, ResolveDependencies,
  ResolveInnerError, Resolver, resolver::ResolveResultWithHint,
};

type Entry = Arc<OnceCell<Option<(ResolveResultWithHint, ResolveDependencies)>>>;
type Directories = FxDashMap<(Context, DependencyCategory), Directory>;

#[derive(Debug)]
struct Directory {
  /// Heuristic: always bypass the cache for the first importer seen in this
  /// directory and dependency category. This avoids allocating per-package
  /// entries if it's the only importer. Other importers start caching on
  /// their first request, even for packages this importer never requested.
  uncached_importer: ModuleIdentifier,
  requests: FxHashMap<Box<str>, Entry>,
}

/// Shares package lookups in one module graph build. For the factory's default
/// options, the dependency category selects the resolver (e.g. ESM vs CJS).
#[derive(Debug, Default)]
pub(crate) struct TransientResolveCache(Arc<ArcSwapOption<Directories>>);

impl TransientResolveCache {
  pub(crate) fn begin_build(&self) -> impl Drop + use<> {
    self.0.store(Some(Arc::default()));
    // Release the entries before sealing, including on a failed make.
    scopeguard::guard(Arc::clone(&self.0), |cache| cache.store(None))
  }

  pub(crate) fn clear(&self) {
    self.0.store(None);
  }

  fn entry(&self, args: &ResolveArgs<'_>) -> Option<Entry> {
    // Package lookups often walk the same node_modules directories. Avoid
    // storing the many distinct relative paths and per-rule resolver options.
    if args.resolve_to_context
      || args.resolve_options.is_some()
      || args.specifier.starts_with(['.', '/', '\\'])
      || args.specifier.as_bytes().get(1) == Some(&b':')
    {
      return None;
    }
    let importer = *args.importer?;
    let cache = self.0.load();
    let cache = cache.as_ref()?;
    // Context is interned. Borrow the specifier on hits and never hold a
    // shard lock while resolving or waiting for the first caller.
    let key = (args.context.clone(), *args.dependency_category);
    if let Some(dir) = cache.get(&key) {
      if dir.uncached_importer == importer {
        return None;
      }
      if let Some(entry) = dir.requests.get(args.specifier) {
        return Some(Arc::clone(entry));
      }
    }
    let mut dir = cache.entry(key).or_insert_with(|| Directory {
      uncached_importer: importer,
      requests: Default::default(),
    });
    if dir.uncached_importer == importer {
      return None;
    }
    Some(Arc::clone(
      dir.requests.entry(args.specifier.into()).or_default(),
    ))
  }

  pub(crate) async fn resolve(
    &self,
    resolver: &Resolver,
    args: &ResolveArgs<'_>,
  ) -> (
    Result<ResolveResultWithHint, ResolveInnerError>,
    ResolveDependencies,
  ) {
    let resolve = || resolver.resolve_with_context_and_hint(args.context.as_path(), args.specifier);
    let Some(entry) = self.entry(args) else {
      return resolve().await;
    };
    // Only share successful resources. On failure, let all waiters retry
    // independently so they get their own errors without serializing retries.
    let mut own_result = None;
    let shared = entry
      .get_or_init(|| async {
        match resolve().await {
          (Ok(result @ ResolveResultWithHint::Resource(..)), dependencies) => {
            Some((result, dependencies))
          }
          other => {
            own_result = Some(other);
            None
          }
        }
      })
      .await;
    if let Some((result, dependencies)) = shared {
      (Ok(result.clone()), dependencies.clone())
    } else if let Some(result) = own_result {
      result
    } else {
      resolve().await
    }
  }
}
