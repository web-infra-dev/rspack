import { createRequire } from 'node:module';
import type { JsLoaderRunState } from '@rspack/binding';
import { pickCustomBuildInfoFields } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import { isNil } from '../util';
import type { WorkerCompilerOptions } from './protocol';
import { extractLoaderName } from './utils';

const require = createRequire(import.meta.url);

export function getCompilerThreadId(): number {
  if (IS_BROWSER || process.env.WASM) return 0;
  const { threadId } =
    require('node:worker_threads') as typeof import('node:worker_threads');
  return threadId;
}

const parallelCompilers = new WeakSet<Compiler>();

export function hasParallelLoaders(compiler: Compiler): boolean {
  return parallelCompilers.has(compiler);
}

export function markParallelCompiler(compiler: Compiler): boolean {
  if (parallelCompilers.has(compiler)) {
    return false;
  }
  parallelCompilers.add(compiler);
  return true;
}

const UNCLONEABLE_PATH_DEPTH = 6;

function findUncloneablePath(
  value: unknown,
  path: string,
  depth: number,
): { path: string; reason: string } | undefined {
  try {
    structuredClone(value);
    return undefined;
  } catch (e: any) {
    if (depth > 0 && typeof value === 'object' && value !== null) {
      for (const key of Object.keys(value)) {
        const deeper = findUncloneablePath(
          (value as Record<string, unknown>)[key],
          `${path}.${key}`,
          depth - 1,
        );
        if (deeper) {
          return deeper;
        }
      }
    }
    return { path, reason: e.message };
  }
}

function checkCloneableProps(
  task: Record<string, unknown>,
  loaderRequest: string,
): void {
  const found: { path: string; reason: string }[] = [];

  for (const key of Object.keys(task)) {
    const uncloneable = findUncloneablePath(
      task[key],
      key,
      UNCLONEABLE_PATH_DEPTH,
    );
    if (uncloneable) {
      found.push(uncloneable);
    }
  }

  if (found.length > 0) {
    const loaderName = loaderRequest
      ? extractLoaderName(loaderRequest)
      : 'Parallel loader';
    const details = found
      .map((item) => `  ${item.path}: ${item.reason}`)
      .join('\n');

    throw new Error(
      `${loaderName} cannot run with \`parallel: true\`. A parallel loader runs in a worker thread and receives its loader context through a structured clone, so the loader options and the custom \`module.buildInfo\` fields the module already carries all have to be cloneable:\n${details}\nEither remove \`parallel\` from this loader, or keep the value above out of the loader options and \`module.buildInfo\`.`,
    );
  }
}

export function serializeLoaderOptionsForParallel(
  value: unknown,
): Buffer | undefined {
  if (IS_BROWSER || process.env.WASM) return undefined;
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return serialize(value);
  } catch {
    return undefined;
  }
}

export function assertCloneableLoaderOptions(
  options: unknown,
  loaderRequest: string,
): never {
  checkCloneableProps({ options }, loaderRequest);
  const { serialize } = require('node:v8') as typeof import('node:v8');
  serialize(options);
  const loaderName = loaderRequest
    ? extractLoaderName(loaderRequest)
    : 'Parallel loader';
  throw new Error(
    `${loaderName} cannot run with \`parallel: true\` because its options are not structured-cloneable.`,
  );
}

export function serializeWorkerCompilerOptions(compiler: Compiler): {
  serialized?: Buffer;
  error?: string;
} {
  if (IS_BROWSER || process.env.WASM) return {};
  const { output } = compiler.options;
  const value: WorkerCompilerOptions = {
    mode: compiler.options.mode,
    experimentsCss: compiler.options.experiments.css,
    rootContext: compiler.context,
    loaderOptions: compiler.options.loader,
    outputOptions: {
      environment: output.environment,
      hashSalt: output.hashSalt,
      hashFunction: output.hashFunction,
      hashDigest: output.hashDigest,
      hashDigestLength: output.hashDigestLength,
    },
  };
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return { serialized: serialize(value) };
  } catch (error) {
    try {
      if (compiler.options.loader) {
        checkCloneableProps({ 'options.loader': compiler.options.loader }, '');
      }
      checkCloneableProps({ options: value }, '');
    } catch (cloneError) {
      return {
        error:
          cloneError instanceof Error ? cloneError.message : String(cloneError),
      };
    }
    return {
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

export function readAdditionalData(state: JsLoaderRunState): unknown {
  if (!isNil(state.additionalData)) return state.additionalData;
  if (!IS_BROWSER && !process.env.WASM && state.additionalDataSerialized) {
    const { deserialize } = require('node:v8') as typeof import('node:v8');
    return deserialize(state.additionalDataSerialized);
  }
  return undefined;
}

export function writeAdditionalData(
  state: JsLoaderRunState,
  value: unknown,
  mode: 'main' | 'main-serialized' | 'worker',
): void {
  state.additionalData = undefined;
  state.additionalDataSerialized = undefined;
  if (isNil(value)) return;
  if (mode !== 'worker') {
    state.additionalData = value;
    if (mode !== 'main-serialized' || IS_BROWSER || process.env.WASM) return;
  }
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    state.additionalDataSerialized = serialize(value);
  } catch (error) {
    if (mode === 'worker') {
      throw new Error(
        'additionalData cannot be transferred to a parallel loader because it is not structured-cloneable.',
        { cause: error },
      );
    }
    // Non-cloneable values stay on the main thread unless a parallel loader consumes them.
  }
}

export function assertCloneableBuildInfo(
  buildInfo: Record<string, unknown>,
  loaderRequest?: string,
): void {
  if (IS_BROWSER || process.env.WASM) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
}
