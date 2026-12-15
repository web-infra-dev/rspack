import { deserialize, serialize } from 'node:v8';
import { threadId } from 'node:worker_threads';
import type { JsLoaderRunState } from '@rspack/binding';
import { pickCustomBuildInfoFields } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import { isNil } from '../util';
import { checkCloneableProps, extractLoaderName, isWasmBinding } from './utils';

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

export function assertCloneableLoaderOptions(
  options: unknown,
  loaderRequest: string,
): never {
  checkCloneableProps({ options }, loaderRequest);
  let cause: unknown;
  if (!isWasmBinding()) {
    try {
      serialize(options);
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

export function readAdditionalData(state: JsLoaderRunState): unknown {
  if (!isNil(state.additionalData)) return state.additionalData;
  if (!isWasmBinding() && state.additionalDataSerialized) {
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
  if (isWasmBinding()) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
}
