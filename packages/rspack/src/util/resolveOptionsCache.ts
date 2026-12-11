import type { RawResolveOptionsWithDependencyType } from '@rspack/binding';
import { getRawResolve } from '../config/adapterResolve';
import type { Resolve } from '../config/types';

export type ResolveOptionsWithDependencyType = Resolve & {
  dependencyType?: string;
  resolveToContext?: boolean;
};

export const EMPTY_RESOLVE_OPTIONS: ResolveOptionsWithDependencyType = {};

export function getRawResolveOptionsWithDependencyType(
  resolveOptionsWithDepType: ResolveOptionsWithDependencyType,
): RawResolveOptionsWithDependencyType {
  const { dependencyType, resolveToContext, ...resolve } =
    resolveOptionsWithDepType;
  return {
    ...getRawResolve(resolve),
    dependencyType,
    resolveToContext,
  };
}

const keepRegExpInCacheKey = (_key: string, value: unknown) =>
  value instanceof RegExp ? { regexp: String(value) } : value;

export function getResolveOptionsCacheKey(
  resolveOptions: ResolveOptionsWithDependencyType,
): string {
  return JSON.stringify(resolveOptions, keepRegExpInCacheKey);
}

export class ResolveOptionsCache<T> {
  #direct = new WeakMap<ResolveOptionsWithDependencyType, T>();
  #stringified = new Map<string, T>();

  getOrCreate(
    resolveOptions: ResolveOptionsWithDependencyType | undefined,
    create: (
      resolveOptions: ResolveOptionsWithDependencyType,
      ident: string,
    ) => T,
  ): T {
    const key = resolveOptions || EMPTY_RESOLVE_OPTIONS;
    const directHit = this.#direct.get(key);
    if (directHit !== undefined) {
      return directHit;
    }

    const ident = getResolveOptionsCacheKey(key);
    const stringifiedHit = this.#stringified.get(ident);
    if (stringifiedHit !== undefined) {
      this.#direct.set(key, stringifiedHit);
      return stringifiedHit;
    }

    const value = create(key, ident);
    this.#direct.set(key, value);
    this.#stringified.set(ident, value);
    return value;
  }
}
