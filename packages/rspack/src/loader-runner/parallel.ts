import { createRequire } from 'node:module';
import binding, { type JsLoaderRunState } from '@rspack/binding';
import { pickCustomBuildInfoFields } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import { isNil } from '../util';
import { checkCloneableProps, extractLoaderName } from './utils';
import type { WorkerCompilerOptions } from './workerShared';

const require = createRequire(import.meta.url);
const WASI_DISPOSE_SYMBOL = Symbol.for('napi.rs.wasi.dispose');

export function isWasmBinding(): boolean {
  return (
    !IS_BROWSER &&
    (Boolean(process.env.WASM) ||
      Boolean(binding && WASI_DISPOSE_SYMBOL in binding))
  );
}

export function getCompilerThreadId(): number {
  if (IS_BROWSER || isWasmBinding()) return 0;
  const { threadId } =
    require('node:worker_threads') as typeof import('node:worker_threads');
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
  if (IS_BROWSER || isWasmBinding()) return undefined;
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
  if (!IS_BROWSER && !isWasmBinding()) {
    const { serialize } = require('node:v8') as typeof import('node:v8');
    serialize(options);
  }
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
  if (IS_BROWSER || isWasmBinding()) return {};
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
  if (!IS_BROWSER && !isWasmBinding() && state.additionalDataSerialized) {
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
    if (mode !== 'main-serialized') return;
  }
  if (IS_BROWSER || isWasmBinding()) return;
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
  if (IS_BROWSER || isWasmBinding()) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
}
