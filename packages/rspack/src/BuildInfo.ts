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
): binding.BuildInfo => {
  if (inlineJson !== undefined) {
    assignParsedExtras(target, JSON.parse(inlineJson));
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

export interface EncodedBuildInfoExtras {
  jsonKeys?: string[];
  jsonValues?: string[];
}

export const encodeBuildInfoExtras = (
  source: Record<string, unknown>,
): EncodedBuildInfoExtras | undefined => {
  const keys = Object.keys(source);
  let jsonKeys: string[] | undefined;
  let jsonValues: string[] | undefined;

  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (knownBuildInfoFields.has(key)) {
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
      // Skip values that cannot be serialized to JSON.
    }
  }

  if (jsonKeys === undefined) {
    return undefined;
  }
  return { jsonKeys, jsonValues };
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
