import type { OutputNormalized } from '../config/normalization';
import type { Mode } from '../config/types';
import * as swc from '../swc';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';

export interface WorkerCompilerOptions {
  mode: Mode | undefined;
  experimentsCss: boolean | undefined;
  rootContext: string;
  loaderOptions: Record<string, unknown> | undefined;
  outputOptions: {
    environment: OutputNormalized['environment'];
    hashSalt: OutputNormalized['hashSalt'];
    hashFunction: OutputNormalized['hashFunction'];
    hashDigest: OutputNormalized['hashDigest'];
    hashDigestLength: OutputNormalized['hashDigestLength'];
  };
}

export function createWorkerCompiler(
  experimentsCss: boolean | undefined,
  base?: Record<string, any>,
) {
  return {
    ...base,
    options: {
      ...base?.options,
      experiments: {
        ...base?.options?.experiments,
        css: experimentsCss,
      },
    },
    rspack: {
      version: WEBPACK_VERSION,
      rspackVersion: RSPACK_VERSION,
      experiments: {
        swc,
      },
    },
    webpack: {
      version: WEBPACK_VERSION,
      rspackVersion: RSPACK_VERSION,
      util: {
        createHash,
        cleverMerge,
      },
    },
  };
}

export interface CreateWorkerCompilationOptions {
  base?: Record<string, any>;
  getHash: () => string | null;
  outputOptions: WorkerCompilerOptions['outputOptions'];
  getPath: (template: any, data: Record<string, any>) => string;
  getPathWithInfo: (
    template: any,
    data: Record<string, any>,
    info?: Record<string, any>,
  ) => { path: string; info: Record<string, any> };
  getAssetPath: (template: any, data: Record<string, any>) => string;
  getAssetPathWithInfo: (
    template: any,
    data: Record<string, any>,
    info?: Record<string, any>,
  ) => { path: string; info: Record<string, any> };
}

export function createWorkerCompilation({
  base,
  getHash,
  outputOptions,
  getPath,
  getPathWithInfo,
  getAssetPath,
  getAssetPathWithInfo,
}: CreateWorkerCompilationOptions) {
  const withHash = (data: Record<string, any>) =>
    data.hash ? data : { hash: getHash() ?? undefined, ...data };
  const callPathWithInfo = (
    invoke: CreateWorkerCompilationOptions['getPathWithInfo'],
    filename: any,
    data: Record<string, any>,
  ) => {
    const info: Record<string, any> = {};
    const template =
      typeof filename === 'function' ? filename(data, info) : filename;
    const result = invoke(
      template,
      data,
      typeof filename === 'function' ? info : undefined,
    );
    Object.assign(info, result.info);
    return { path: result.path, info };
  };

  return {
    ...base,
    get hash(): string | null {
      return getHash();
    },
    options: {
      ...base?.options,
      output: {
        ...base?.options?.output,
        environment:
          base?.options?.output?.environment ?? outputOptions.environment,
      },
    },
    outputOptions,
    getPath(filename: any, data: Record<string, any> = {}) {
      const next = withHash(data);
      const template =
        typeof filename === 'function' ? filename(next) : filename;
      return getPath(template, next);
    },
    getPathWithInfo(filename: any, data: Record<string, any> = {}) {
      return callPathWithInfo(getPathWithInfo, filename, withHash(data));
    },
    getAssetPath(filename: any, data: Record<string, any> = {}) {
      const template =
        typeof filename === 'function' ? filename(data) : filename;
      return getAssetPath(template, data);
    },
    getAssetPathWithInfo(filename: any, data: Record<string, any> = {}) {
      return callPathWithInfo(getAssetPathWithInfo, filename, data);
    },
  };
}
