import util from 'node:util';
import binding from '@rspack/binding';
import type { Source } from 'webpack-sources';
import { deserializeExtraBuffer } from './util/extrasSerializer';
import {
  BUILD_INFO_ASSETS_SYMBOL,
  BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL,
  BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL,
  BUILD_INFO_FILE_DEPENDENCIES_SYMBOL,
  BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL,
  COMMIT_CUSTOM_FIELDS_SYMBOL,
} from './util/symbols';

const $assets: unique symbol = Symbol('assets');

declare module '@rspack/binding' {
  interface Assets {
    [$assets]: Record<string, Source>;
  }

  interface KnownBuildInfo {
    [BUILD_INFO_ASSETS_SYMBOL]: binding.Assets;
    [BUILD_INFO_FILE_DEPENDENCIES_SYMBOL]: string[];
    [BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL]: string[];
    [BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL]: string[];
    [BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL]: string[];
    [COMMIT_CUSTOM_FIELDS_SYMBOL](): void;
    assets: Record<string, Source>;
    fileDependencies: Set<string>;
    contextDependencies: Set<string>;
    missingDependencies: Set<string>;
    buildDependencies: Set<string>;
  }
}

Object.defineProperty(binding.KnownBuildInfo.prototype, util.inspect.custom, {
  enumerable: true,
  configurable: true,
  value(this: binding.KnownBuildInfo): any {
    return {
      ...this,
      assets: this.assets,
      fileDependencies: this.fileDependencies,
      contextDependencies: this.contextDependencies,
      missingDependencies: this.missingDependencies,
      buildDependencies: this.buildDependencies,
    };
  },
});

Object.defineProperty(binding.KnownBuildInfo.prototype, 'assets', {
  enumerable: true,
  configurable: true,
  get(this: binding.KnownBuildInfo): Record<string, Source> {
    if (this[BUILD_INFO_ASSETS_SYMBOL][$assets]) {
      return this[BUILD_INFO_ASSETS_SYMBOL][$assets];
    }
    const assets = new Proxy(Object.create(null), {
      ownKeys: () => {
        return this[BUILD_INFO_ASSETS_SYMBOL].keys();
      },
      getOwnPropertyDescriptor() {
        return {
          enumerable: true,
          configurable: true,
        };
      },
    }) as Record<string, Source>;
    Object.defineProperty(this[BUILD_INFO_ASSETS_SYMBOL], $assets, {
      enumerable: false,
      configurable: true,
      value: assets,
    });
    return assets;
  },
});

Object.defineProperty(binding.KnownBuildInfo.prototype, 'fileDependencies', {
  enumerable: true,
  configurable: true,
  get(this: binding.KnownBuildInfo): Set<string> {
    return new Set(this[BUILD_INFO_FILE_DEPENDENCIES_SYMBOL]);
  },
});

Object.defineProperty(binding.KnownBuildInfo.prototype, 'contextDependencies', {
  enumerable: true,
  configurable: true,
  get(this: binding.KnownBuildInfo): Set<string> {
    return new Set(this[BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL]);
  },
});

Object.defineProperty(binding.KnownBuildInfo.prototype, 'missingDependencies', {
  enumerable: true,
  configurable: true,
  get(this: binding.KnownBuildInfo): Set<string> {
    return new Set(this[BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL]);
  },
});

Object.defineProperty(binding.KnownBuildInfo.prototype, 'buildDependencies', {
  enumerable: true,
  configurable: true,
  get(this: binding.KnownBuildInfo): Set<string> {
    return new Set(this[BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL]);
  },
});

export type { BuildInfo } from '@rspack/binding';

const knownBuildInfoFields: Set<string> = new Set([
  'assets',
  'fileDependencies',
  'contextDependencies',
  'missingDependencies',
  'buildDependencies',
]);

const knownBuildInfoSymbols: Set<symbol> = new Set([
  BUILD_INFO_ASSETS_SYMBOL,
  BUILD_INFO_FILE_DEPENDENCIES_SYMBOL,
  BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL,
  BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL,
  BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL,
  COMMIT_CUSTOM_FIELDS_SYMBOL,
]);

const lazyExtraDescriptors = new Map<string, PropertyDescriptor>();
const lazyShapeCache = new Map<string, PropertyDescriptorMap>();
const MAX_LAZY_SHAPE_CACHE = 256;

const decodeRawExtra = (raw: string | Buffer | null | undefined): unknown => {
  if (typeof raw === 'string') {
    return JSON.parse(raw);
  }
  if (raw != null) {
    return deserializeExtraBuffer(raw);
  }
  return undefined;
};

const getLazyExtraDescriptor = (key: string): PropertyDescriptor => {
  let desc = lazyExtraDescriptors.get(key);
  if (desc !== undefined) {
    return desc;
  }
  desc = {
    enumerable: true,
    configurable: true,
    get(this: binding.KnownBuildInfo): unknown {
      const value = decodeRawExtra(binding.buildInfoGetExtra(this, key));
      if (Object.isExtensible(this)) {
        Object.defineProperty(this, key, {
          value,
          writable: true,
          enumerable: true,
          configurable: true,
        });
      }
      return value;
    },
    set(this: binding.KnownBuildInfo, value: unknown) {
      Object.defineProperty(this, key, {
        value,
        writable: true,
        enumerable: true,
        configurable: true,
      });
    },
  };
  lazyExtraDescriptors.set(key, desc);
  return desc;
};

const getLazyShape = (keys: string[]): PropertyDescriptorMap | undefined => {
  let cacheKey = keys[0];
  if (cacheKey.includes('\0')) {
    return undefined;
  }
  for (let i = 1; i < keys.length; i++) {
    const k = keys[i];
    if (k.includes('\0')) {
      return undefined;
    }
    cacheKey += `\0${k}`;
  }
  let shape = lazyShapeCache.get(cacheKey);
  if (shape !== undefined) {
    return shape;
  }
  shape = Object.create(null) as PropertyDescriptorMap;
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    shape[key] = getLazyExtraDescriptor(key);
  }
  if (lazyShapeCache.size < MAX_LAZY_SHAPE_CACHE) {
    lazyShapeCache.set(cacheKey, shape);
  }
  return shape;
};

const installLazyExtraKeys = (target: object, extraKeys: string[]) => {
  const len = extraKeys.length;
  if (len === 0) {
    return;
  }
  if (len === 1) {
    const key = extraKeys[0];
    Object.defineProperty(target, key, getLazyExtraDescriptor(key));
    return;
  }
  const shape = getLazyShape(extraKeys);
  if (shape !== undefined) {
    Object.defineProperties(target, shape);
    return;
  }
  for (let i = 0; i < len; i++) {
    const key = extraKeys[i];
    Object.defineProperty(target, key, getLazyExtraDescriptor(key));
  }
};

const assignParsedExtras = (
  target: Record<string, unknown>,
  parsed: Record<string, unknown>,
) => {
  if (Object.hasOwn(parsed, '__proto__')) {
    const keys = Object.keys(parsed);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      if (key === '__proto__') {
        Object.defineProperty(target, key, {
          value: parsed[key],
          writable: true,
          enumerable: true,
          configurable: true,
        });
      } else {
        target[key] = parsed[key];
      }
    }
    return;
  }
  Object.assign(target, parsed);
};

export const hydrateBuildInfo = (
  target: binding.BuildInfo,
  inlineJson?: string,
  extraKeys?: string[],
): binding.BuildInfo => {
  if (inlineJson !== undefined) {
    assignParsedExtras(
      target as Record<string, unknown>,
      JSON.parse(inlineJson) as Record<string, unknown>,
    );
  }
  if (extraKeys !== undefined) {
    installLazyExtraKeys(target, extraKeys);
  }
  return target;
};

export const copyBuildInfoFields = (
  buildInfo: binding.BuildInfo,
  input: object,
) => {
  const inputRecord = input as Record<PropertyKey, unknown>;
  for (const key of Reflect.ownKeys(input)) {
    if (
      (typeof key === 'string' && knownBuildInfoFields.has(key)) ||
      (typeof key === 'symbol' && knownBuildInfoSymbols.has(key))
    ) {
      continue;
    }
    (buildInfo as Record<PropertyKey, unknown>)[key] = inputRecord[key];
  }
};

export const commitCustomFieldsToRust = (buildInfo: binding.BuildInfo) => {
  // Sync custom buildInfo fields to the Rust side for later persistent caching by Rust.
  if (Object.keys(buildInfo).some((key) => !knownBuildInfoFields.has(key))) {
    buildInfo[COMMIT_CUSTOM_FIELDS_SYMBOL]();
  }
};

export const pickCustomBuildInfoFields = (
  buildInfo: Record<string, unknown> | undefined,
): Record<string, unknown> => {
  if (!buildInfo) {
    return {};
  }
  const custom: Record<string, unknown> = {};
  for (const key of Object.keys(buildInfo)) {
    if (!knownBuildInfoFields.has(key)) {
      custom[key] = buildInfo[key];
    }
  }
  return custom;
};

export const replaceCustomBuildInfoFields = (
  buildInfo: Record<string, unknown>,
  custom: Record<string, unknown>,
) => {
  for (const key of Object.keys(buildInfo)) {
    if (!knownBuildInfoFields.has(key) && !Object.hasOwn(custom, key)) {
      delete buildInfo[key];
    }
  }
  Object.assign(buildInfo, custom);
};
