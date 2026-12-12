import util from 'node:util';
import binding from '@rspack/binding';
import type { Source } from 'webpack-sources';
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

// Shared own descriptors installed on every KnownBuildInfo instance.
// Preserve symbol order for Reflect.ownKeys: buildInfoKeys then commitKey.
const knownBuildInfoProperties: PropertyDescriptorMap = {
  [BUILD_INFO_ASSETS_SYMBOL]: {
    enumerable: false,
    configurable: true,
    get(this: binding.KnownBuildInfo): binding.Assets {
      return binding.buildInfoGetAssets(this);
    },
  },
  [BUILD_INFO_FILE_DEPENDENCIES_SYMBOL]: {
    enumerable: false,
    configurable: true,
    get(this: binding.KnownBuildInfo): string[] {
      return binding.buildInfoGetDependencies(this, 0) as string[];
    },
  },
  [BUILD_INFO_CONTEXT_DEPENDENCIES_SYMBOL]: {
    enumerable: false,
    configurable: true,
    get(this: binding.KnownBuildInfo): string[] {
      return binding.buildInfoGetDependencies(this, 1) as string[];
    },
  },
  [BUILD_INFO_MISSING_DEPENDENCIES_SYMBOL]: {
    enumerable: false,
    configurable: true,
    get(this: binding.KnownBuildInfo): string[] {
      return binding.buildInfoGetDependencies(this, 2) as string[];
    },
  },
  [BUILD_INFO_BUILD_DEPENDENCIES_SYMBOL]: {
    enumerable: false,
    configurable: true,
    get(this: binding.KnownBuildInfo): string[] {
      return binding.buildInfoGetDependencies(this, 3) as string[];
    },
  },
  [COMMIT_CUSTOM_FIELDS_SYMBOL]: {
    enumerable: false,
    configurable: true,
    writable: false,
    value(this: binding.KnownBuildInfo) {
      binding.buildInfoCommitExtras(this);
    },
  },
};

export const attachBuildInfoProperties = (
  target: binding.KnownBuildInfo,
): binding.BuildInfo => {
  Object.defineProperties(target, knownBuildInfoProperties);
  return target as binding.BuildInfo;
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
