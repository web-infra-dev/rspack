import path from 'node:path';
import type {
  RawOptions,
  RawResolveOptionsWithDependencyType,
} from '@rspack/binding';
import type { Resolve } from './types';

export type ResolveOptionsWithDependencyType = Resolve & {
  dependencyType?: string;
  resolveToContext?: boolean;
};

export const EMPTY_RESOLVE_OPTIONS: ResolveOptionsWithDependencyType = {};

const keepRegExpInCacheKey = (_key: string, value: unknown) =>
  value instanceof RegExp ? { regexp: String(value) } : value;

export function getResolveOptionsCacheKey(
  resolveOptions: ResolveOptionsWithDependencyType,
): string {
  return JSON.stringify(resolveOptions, keepRegExpInCacheKey);
}

function getRawExtensionAlias(
  alias: Resolve['extensionAlias'] = {},
): RawOptions['resolve']['extensionAlias'] {
  if (typeof alias === 'object' && alias !== null) {
    const entries = Object.entries(alias).map(([key, value]) => {
      if (Array.isArray(value)) {
        return [key, value];
      }
      return [key, [value]];
    });
    return Object.fromEntries(entries);
  }
  return;
}

function getRawAlias(
  alias: Resolve['alias'] = {},
): RawOptions['resolve']['alias'] {
  if (typeof alias === 'object' && alias !== null && !Array.isArray(alias)) {
    return Object.entries(alias).map(([key, value]) => ({
      path: key,
      redirect: Array.isArray(value) ? value : [value],
    }));
  }
  return false;
}

function getRawResolveByDependency(
  byDependency: Resolve['byDependency'],
): RawOptions['resolve']['byDependency'] {
  if (byDependency === undefined) return byDependency;
  return Object.fromEntries(
    Object.entries(byDependency).map(([k, v]) => [k, getRawResolve(v)]),
  );
}

function getRawTsConfig(
  tsConfig: Resolve['tsConfig'],
): RawOptions['resolve']['tsconfig'] {
  if (typeof tsConfig === 'string') {
    throw new Error('should resolve string tsConfig in normalization');
  }

  if (tsConfig === undefined) return tsConfig;
  const { configFile, references } = tsConfig;
  return {
    // WASI's cwd can differ from the JavaScript host's working directory.
    configFile: path.resolve(configFile),
    referencesType:
      references === 'auto' ? 'auto' : references ? 'manual' : 'disabled',
    references: references === 'auto' ? undefined : references,
  };
}

export function getRawResolve(resolve: Resolve): RawOptions['resolve'] {
  return {
    ...resolve,
    alias: getRawAlias(resolve.alias),
    fallback: getRawAlias(resolve.fallback),
    extensionAlias: getRawExtensionAlias(resolve.extensionAlias) as Record<
      string,
      string[]
    >,
    tsconfig: getRawTsConfig(resolve.tsConfig),
    byDependency: getRawResolveByDependency(resolve.byDependency),
  };
}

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
