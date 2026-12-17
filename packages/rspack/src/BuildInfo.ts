import util from 'node:util';
import binding from '@rspack/binding';
import type { Source } from 'webpack-sources';
import {
  deserializeExtraBuffer,
  serializeExtraBuffer,
} from './util/extrasSerializer';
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

const knownBuildInfoFieldList = [
  'assets',
  'fileDependencies',
  'contextDependencies',
  'missingDependencies',
  'buildDependencies',
] as const;

const knownBuildInfoFields: Set<string> = new Set(knownBuildInfoFieldList);

const knownBuildInfoSymbols: Set<symbol> = new Set([
  BUILD_INFO_ASSETS_SYMBOL,
  BUILD_INFO_FILE_DEPENDENCIES_SYMBOL,
  BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL,
  BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL,
  BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL,
  COMMIT_CUSTOM_FIELDS_SYMBOL,
]);

export interface EncodedBuildInfoExtras {
  keepKeys?: string[];
  bufferKeys?: string[];
  bufferValues?: Buffer[];
  jsonKeys?: string[];
  jsonValues?: string[];
}

const lazyExtraDescriptors = new Map<string, PropertyDescriptor>();
const lazyExtraGetters = new Map<string, () => unknown>();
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
  const getter = function (this: binding.KnownBuildInfo): unknown {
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
  };
  const setter = function (this: binding.KnownBuildInfo, value: unknown) {
    Object.defineProperty(this, key, {
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  };
  desc = {
    enumerable: true,
    configurable: true,
    get: getter,
    set: setter,
  };
  lazyExtraDescriptors.set(key, desc);
  lazyExtraGetters.set(key, getter);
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
): void => {
  for (let i = 0; i < knownBuildInfoFieldList.length; i++) {
    const key = knownBuildInfoFieldList[i];
    if (Object.hasOwn(parsed, key)) {
      delete parsed[key];
    }
  }
  if (Object.hasOwn(parsed, '__proto__')) {
    const protoValue = parsed.__proto__;
    delete parsed.__proto__;
    Object.assign(target, parsed);
    Object.defineProperty(target, '__proto__', {
      value: protoValue,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  } else {
    Object.assign(target, parsed);
  }
};

export const hydrateBuildInfo = (
  target: binding.BuildInfo,
  inlineJson?: string,
  extraKeys?: string[],
): binding.BuildInfo => {
  if (inlineJson !== undefined) {
    assignParsedExtras(target, JSON.parse(inlineJson));
  }
  if (extraKeys !== undefined) {
    installLazyExtraKeys(target, extraKeys);
  }
  return target;
};

export const copyBuildInfoFields = (
  target: binding.BuildInfo,
  source: Record<string, unknown>,
): void => {
  for (const key of Object.getOwnPropertyNames(source)) {
    if (key !== 'assets') {
      target[key] = source[key];
    }
  }
  const sourceRecord = source as Record<PropertyKey, unknown>;
  const targetRecord = target as Record<PropertyKey, unknown>;
  for (const sym of Object.getOwnPropertySymbols(source)) {
    if (!knownBuildInfoSymbols.has(sym)) {
      targetRecord[sym] = sourceRecord[sym];
    }
  }
};

const MAX_PLAIN_JSON_DEPTH = 16;

// Fast recursive check that only accepts values whose JSON.stringify output
// round-trips without loss (plain objects/arrays, finite non--0 numbers, strings,
// booleans, null). Anything else (Set, Map, Date, RegExp, BigInt, Uint8Array,
// circular/deep graphs, sparse arrays, -0/NaN/Infinity, toJSON) goes to v8.serialize.
const isPlainJsonValue = (value: unknown, depth: number): boolean => {
  if (value === null) {
    return true;
  }
  const type = typeof value;
  if (type === 'string' || type === 'boolean') {
    return true;
  }
  if (type === 'number') {
    return Number.isFinite(value) && !Object.is(value, -0);
  }
  if (type !== 'object' || depth >= MAX_PLAIN_JSON_DEPTH) {
    return false;
  }
  if (Array.isArray(value)) {
    if (Object.getPrototypeOf(value) !== Array.prototype) {
      return false;
    }
    const len = value.length;
    for (let i = 0; i < len; i++) {
      if (!(i in value) || !isPlainJsonValue(value[i], depth + 1)) {
        return false;
      }
    }
    return true;
  }
  const proto = Object.getPrototypeOf(value);
  if (proto !== Object.prototype && proto !== null) {
    return false;
  }
  const record = value as Record<string, unknown>;
  if (typeof record.toJSON === 'function') {
    return false;
  }
  for (const key in record) {
    if (!Object.hasOwn(record, key)) {
      continue;
    }
    const prop = record[key];
    if (
      prop === undefined ||
      typeof prop === 'function' ||
      typeof prop === 'symbol'
    ) {
      return false;
    }
    if (!isPlainJsonValue(prop, depth + 1)) {
      return false;
    }
  }
  return true;
};

const isUntouchedLazyExtra = (
  source: Record<string, unknown>,
  key: string,
): boolean => {
  const lazyGetter = lazyExtraGetters.get(key);
  if (lazyGetter === undefined) {
    return false;
  }
  return Object.getOwnPropertyDescriptor(source, key)?.get === lazyGetter;
};

export const encodeBuildInfoExtras = (
  source: Record<string, unknown>,
): EncodedBuildInfoExtras | undefined => {
  const keys = Object.keys(source);
  const checkLazy = lazyExtraGetters.size > 0;
  let keepKeys: string[] | undefined;
  let bufferKeys: string[] | undefined;
  let bufferValues: Buffer[] | undefined;
  let jsonKeys: string[] | undefined;
  let jsonValues: string[] | undefined;

  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (knownBuildInfoFields.has(key)) {
      continue;
    }
    if (checkLazy && isUntouchedLazyExtra(source, key)) {
      if (keepKeys === undefined) {
        keepKeys = [];
      }
      keepKeys.push(key);
      continue;
    }
    const value = source[key];
    if (
      value === undefined ||
      typeof value === 'function' ||
      typeof value === 'symbol'
    ) {
      continue;
    }
    let isPlain = false;
    try {
      isPlain = isPlainJsonValue(value, 0);
    } catch {
      // Fall through to v8.serialize / JSON fallback for throwing getters.
    }
    if (isPlain) {
      try {
        const json = JSON.stringify(value);
        if (json !== undefined) {
          if (jsonKeys === undefined) {
            jsonKeys = [];
            jsonValues = [];
          }
          jsonKeys.push(key);
          jsonValues!.push(json);
          continue;
        }
      } catch {
        // Fall through to v8.serialize if a getter threw during stringify.
      }
    }
    const buffer = serializeExtraBuffer(value);
    if (buffer !== undefined) {
      if (bufferKeys === undefined) {
        bufferKeys = [];
        bufferValues = [];
      }
      bufferKeys.push(key);
      bufferValues!.push(buffer);
      continue;
    }
    try {
      const json = JSON.stringify(value);
      if (json !== undefined) {
        if (jsonKeys === undefined) {
          jsonKeys = [];
          jsonValues = [];
        }
        jsonKeys.push(key);
        jsonValues!.push(json);
      }
    } catch {
      // Skip values that cannot be serialized via v8 or JSON.
    }
  }

  if (
    keepKeys === undefined &&
    bufferKeys === undefined &&
    jsonKeys === undefined
  ) {
    return undefined;
  }
  return { keepKeys, bufferKeys, bufferValues, jsonKeys, jsonValues };
};

Object.defineProperty(
  binding.KnownBuildInfo.prototype,
  COMMIT_CUSTOM_FIELDS_SYMBOL,
  {
    enumerable: false,
    configurable: true,
    value(this: binding.BuildInfo) {
      const encoded = encodeBuildInfoExtras(this);
      binding.buildInfoCommitExtras(
        this,
        encoded?.keepKeys,
        encoded?.bufferKeys,
        encoded?.bufferValues,
        encoded?.jsonKeys,
        encoded?.jsonValues,
      );
    },
  },
);

export const commitCustomFieldsToRust = (buildInfo: binding.BuildInfo) => {
  // Sync custom buildInfo fields to the Rust side for later persistent caching by Rust.
  buildInfo[COMMIT_CUSTOM_FIELDS_SYMBOL]();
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
