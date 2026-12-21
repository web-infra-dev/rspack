import util from 'node:util';
import binding from '@rspack/binding';
import type { Source } from 'webpack-sources';
import {
  type EncodeExtrasOptions,
  decodeExtra,
  encodeExtras,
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
    [COMMIT_CUSTOM_FIELDS_SYMBOL](includeBuffers?: boolean): void;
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

const buildInfoWorkerEncodeOptions: EncodeExtrasOptions = {
  skipKeys: knownBuildInfoFields,
  includeBuffers: true,
};

const buildInfoCacheEncodeOptions: EncodeExtrasOptions = {
  skipKeys: knownBuildInfoFields,
  includeBuffers: false,
};

export const hydrateBuildInfo = (
  target: binding.BuildInfo,
  keys: string[],
  values: Array<string | Buffer>,
): binding.BuildInfo => {
  for (let i = 0; i < keys.length; i++) {
    Object.defineProperty(target, keys[i], {
      value: decodeExtra(values[i]),
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
  return target;
};

Object.defineProperty(
  binding.KnownBuildInfo.prototype,
  COMMIT_CUSTOM_FIELDS_SYMBOL,
  {
    enumerable: false,
    configurable: true,
    value(this: binding.BuildInfo, includeBuffers = true) {
      const encoded = encodeExtras(
        this,
        includeBuffers
          ? buildInfoWorkerEncodeOptions
          : buildInfoCacheEncodeOptions,
      );
      binding.buildInfoCommitExtras(
        this,
        encoded?.keys,
        encoded?.jsonValues,
        encoded?.bufferValues,
      );
    },
  },
);

export const commitCustomFieldsToRust = (
  buildInfo: binding.BuildInfo,
  includeBuffers = true,
) => {
  // Sync custom buildInfo fields to the Rust side.
  // Worker sync includes ephemeral V8 buffers for non-JSON values; persistent cache only stores JSON.
  buildInfo[COMMIT_CUSTOM_FIELDS_SYMBOL](includeBuffers);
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
