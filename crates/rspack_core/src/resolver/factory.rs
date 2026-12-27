use std::{hash::BuildHasherDefault, sync::Arc};

use dashmap::DashMap;
use rspack_fs::ReadableFileSystem;
use rustc_hash::FxHasher;

use super::resolver_impl::Resolver;
use crate::{DependencyCategory, Resolve, ResolverCache, TransientResolveCache};

#[derive(Debug, Hash, Eq, PartialEq, Clone)]
// Actually this should be ResolveOptionsWithDependencyCategory, it's a mistake from webpack, but keep the alignment for easily find the code in webpack
pub struct ResolveOptionsWithDependencyType {
  pub resolve_options: Option<Box<Resolve>>,
  pub resolve_to_context: bool,
  pub dependency_category: DependencyCategory,
}

#[derive(Debug)]
pub struct ResolverFactory {
  base_options: Resolve,
  resolver: Resolver,
  pub(crate) transient_cache: TransientResolveCache,
  /// Different resolvers are used for different resolution strategies such as ESM and CJS.
  /// All resolvers share the same underlying cache.
  resolvers: DashMap<ResolveOptionsWithDependencyType, Arc<Resolver>, BuildHasherDefault<FxHasher>>,
}

impl ResolverFactory {
  pub fn clear_cache(&self) {
    self.transient_cache.clear();
    self.resolver.clear_cache();
  }

  pub fn set_resolver_cache(&self, cache: Option<ResolverCache>) {
    self.resolver.set_resolver_cache(cache);
  }

  pub fn new(options: Resolve, fs: Arc<dyn ReadableFileSystem>) -> Self {
    Self {
      base_options: options.clone(),
      transient_cache: Default::default(),
      resolver: Resolver::new(options, fs),
      resolvers: Default::default(),
    }
  }

  pub(crate) fn get_loader_resolver(&self) -> Arc<Resolver> {
    self.get(ResolveOptionsWithDependencyType {
      resolve_options: None,
      resolve_to_context: false,
      dependency_category: DependencyCategory::CommonJS,
    })
  }

  pub fn get(&self, options: ResolveOptionsWithDependencyType) -> Arc<Resolver> {
    if let Some(r) = self.resolvers.get(&options) {
      return r.clone();
    }
    let base_options = self.base_options.clone();
    let merged_options = match &options.resolve_options {
      Some(o) => base_options.merge(*o.clone()),
      None => base_options,
    };
    let resolver = Arc::new(self.resolver.clone_with_options(merged_options, &options));
    self.resolvers.entry(options).or_insert(resolver).clone()
  }
}
