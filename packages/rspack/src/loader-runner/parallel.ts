import { threadId } from 'node:worker_threads';
import type { JsLoaderRunState } from '@rspack/binding';
import { pickCustomBuildInfoFields } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import { isNil } from '../util';
import { getV8 } from '../util/v8Serializer';
import { checkCloneableProps, extractLoaderName, isWasmBinding } from './utils';
import type { WorkerCompilerOptions } from './workerShared';

let cachedUseParallelLoaderV2: boolean | undefined;

export function useParallelLoaderV2(): boolean {
  if (cachedUseParallelLoaderV2 === undefined) {
    cachedUseParallelLoaderV2 =
      !isWasmBinding() &&
      process.env.RSPACK_PARALLEL_LOADER?.trim().toLowerCase() !== 'v1';
  }
  return cachedUseParallelLoaderV2;
}

export function getCompilerThreadId(): number {
  if (isWasmBinding()) return 0;
  return threadId;
}

const parallelCompilers = new WeakSet<Compiler>();

export function markParallelCompiler(compiler: Compiler): boolean {
  if (parallelCompilers.has(compiler)) {
    return false;
  }
  parallelCompilers.add(compiler);
  return true;
}

export function hasParallelCompiler(compiler: Compiler): boolean {
  return parallelCompilers.has(compiler);
}

export function serializeLoaderOptionsForParallel(
  value: unknown,
): Buffer | undefined {
  if (isWasmBinding()) return undefined;
  try {
    return getV8().serialize(value);
  } catch {
    return undefined;
  }
}

export function assertCloneableLoaderOptions(
  options: unknown,
  loaderRequest: string,
): never {
  checkCloneableProps({ options }, loaderRequest);
  let cause: unknown;
  if (!isWasmBinding()) {
    try {
      getV8().serialize(options);
    } catch (error) {
      cause = error;
    }
  }
  const loaderName = loaderRequest
    ? extractLoaderName(loaderRequest)
    : 'Parallel loader';
  const reason =
    cause instanceof Error && cause.message ? `: ${cause.message}` : '.';
  throw new Error(
    `${loaderName} cannot run with \`parallel: true\` because its options are not structured-cloneable${reason}`,
    cause !== undefined ? { cause } : undefined,
  );
}

const workerCompilerOptionsCache = new WeakMap<
  Compiler,
  { serialized?: Buffer; error?: string }
>();
const warnedWorkerCompilerOptionsCompilers = new WeakSet<Compiler>();

function serializeWorkerCompilerOptions(compiler: Compiler): {
  serialized?: Buffer;
  error?: string;
} {
  if (isWasmBinding()) return {};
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
  try {
    return { serialized: getV8().serialize(value) };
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

export function getWorkerCompilerOptions(compiler: Compiler): {
  serialized?: Buffer;
  error?: string;
} {
  let cached = workerCompilerOptionsCache.get(compiler);
  if (!cached) {
    cached = serializeWorkerCompilerOptions(compiler);
    workerCompilerOptionsCache.set(compiler, cached);
  }
  return cached;
}

export function warnWorkerCompilerOptionsFallback(
  compiler: Compiler,
  error: string,
): void {
  if (warnedWorkerCompilerOptionsCompilers.has(compiler)) {
    return;
  }
  warnedWorkerCompilerOptionsCompilers.add(compiler);
  compiler
    .getInfrastructureLogger('rspack.ParallelLoader')
    .warn(
      `Falling back to main-thread loader execution because compiler options cannot be serialized for parallel loader workers:\n${error}`,
    );
}

export function readAdditionalData(state: JsLoaderRunState): unknown {
  if (!isNil(state.additionalData)) return state.additionalData;
  if (!isWasmBinding() && state.additionalDataSerialized) {
    return getV8().deserialize(state.additionalDataSerialized);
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
  if (mode === 'main') {
    if (value) {
      state.additionalData = value;
    }
    return;
  }
  if (value === undefined) return;
  if (
    mode === 'main-serialized' &&
    value !== null &&
    (typeof value === 'object' || typeof value === 'function')
  ) {
    state.additionalData = value;
  }
  if (isWasmBinding()) return;
  try {
    state.additionalDataSerialized = getV8().serialize(value);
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
  if (isWasmBinding()) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
}
