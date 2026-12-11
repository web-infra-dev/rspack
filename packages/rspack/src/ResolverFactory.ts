import binding from '@rspack/binding';
import {
  getRawResolve,
  getRawResolveOptionsWithDependencyType,
  type ResolveOptionsWithDependencyType,
} from './config/adapterResolve';
import type { Resolve } from './config/types';
import { Resolver } from './Resolver';
import { cachedCleverMerge } from './util/cleverMerge';
import { ResolveOptionsCache } from './util/resolveOptionsCache';

export type { ResolveOptionsWithDependencyType };

export type WithOptions = {
  withOptions: (
    options: ResolveOptionsWithDependencyType,
  ) => ResolverWithOptions;
};

export type ResolverWithOptions = Resolver & WithOptions;

export class ResolverFactory {
  #binding: binding.JsResolverFactory;
  #cache: Map<string, ResolveOptionsCache<ResolverWithOptions>> = new Map();

  static __to_binding(
    resolver_factory: ResolverFactory,
  ): binding.JsResolverFactory {
    return resolver_factory.#binding;
  }

  constructor(
    pnp: boolean,
    resolveOptions: Resolve,
    loaderResolveOptions: Resolve,
  ) {
    this.#binding = new binding.JsResolverFactory(
      pnp,
      getRawResolve(resolveOptions),
      getRawResolve(loaderResolveOptions),
    );
  }

  #create(
    type: string,
    resolveOptionsWithDepType: ResolveOptionsWithDependencyType,
  ): ResolverWithOptions {
    const binding = this.#binding.get(
      type,
      getRawResolveOptionsWithDependencyType(resolveOptionsWithDepType),
    );
    const resolver = new Resolver(binding) as ResolverWithOptions;
    const childCache = new WeakMap<
      ResolveOptionsWithDependencyType,
      ResolverWithOptions
    >();
    resolver.withOptions = (options: ResolveOptionsWithDependencyType) => {
      const cacheEntry = childCache.get(options);
      if (cacheEntry !== undefined) return cacheEntry;
      const mergedOptions = cachedCleverMerge(
        resolveOptionsWithDepType,
        options,
      );
      const newResolver = this.get(type, mergedOptions);
      childCache.set(options, newResolver);
      return newResolver;
    };
    return resolver;
  }

  get(
    type: string,
    resolveOptions?: ResolveOptionsWithDependencyType,
  ): ResolverWithOptions {
    let typedCaches = this.#cache.get(type);
    if (!typedCaches) {
      typedCaches = new ResolveOptionsCache();
      this.#cache.set(type, typedCaches);
    }
    return typedCaches.getOrCreate(resolveOptions, (options) =>
      this.#create(type, options),
    );
  }
}
