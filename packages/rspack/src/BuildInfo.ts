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
  MODULE_BUILD_INFO_SYMBOL,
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

const dirtyBuildInfoModules = new WeakSet<binding.Module>();

export const markBuildInfoDirty = (module: binding.Module): void => {
  dirtyBuildInfoModules.add(module);
};

export const isBuildInfoDirty = (module: binding.Module): boolean => {
  return dirtyBuildInfoModules.has(module);
};

export const clearBuildInfoDirty = (module: binding.Module): void => {
  dirtyBuildInfoModules.delete(module);
};

export const flushDirtyBuildInfo = (
  module: binding.Module,
  onBeforeCommit?: (buildInfo: binding.BuildInfo) => void,
): void => {
  if (!isBuildInfoDirty(module)) {
    return;
  }
  const buildInfo = Reflect.get(module, MODULE_BUILD_INFO_SYMBOL) as
    binding.BuildInfo | undefined;
  clearBuildInfoDirty(module);
  if (buildInfo) {
    onBeforeCommit?.(buildInfo);
    commitCustomFieldsToRust(buildInfo, true);
  }
};

export const commitCustomFieldsToRust = (
  buildInfo: binding.BuildInfo,
  force = false,
) => {
  // Sync custom buildInfo fields to the Rust side for later persistent caching by Rust.
  if (
    force ||
    Object.keys(buildInfo).some((key) => !knownBuildInfoFields.has(key))
  ) {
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
