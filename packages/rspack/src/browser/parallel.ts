import type { JsLoaderRunState } from '@rspack/binding';
import type { Compiler } from '../Compiler';
import { isNil } from '../util';

export function useParallelLoaderV2(): boolean {
  return false;
}

export function getCompilerThreadId(): number {
  return 0;
}

export function markParallelCompiler(_compiler: Compiler): boolean {
  return false;
}

export function hasParallelCompiler(_compiler: Compiler): boolean {
  return false;
}

export function serializeLoaderOptionsForParallel(
  _value: unknown,
): Buffer | undefined {
  return undefined;
}

export function assertCloneableLoaderOptions(
  _options: unknown,
  _loaderRequest: string,
): never {
  throw new Error('Parallel loaders are not supported in browser');
}

export function getWorkerCompilerOptions(_compiler: Compiler): {
  serialized?: Buffer;
  error?: string;
} {
  return {};
}

export function warnWorkerCompilerOptionsFallback(
  _compiler: Compiler,
  _error: string,
): void {}

export function readAdditionalData(state: JsLoaderRunState): unknown {
  if (!isNil(state.additionalData)) return state.additionalData;
  return undefined;
}

export function writeAdditionalData(
  state: JsLoaderRunState,
  value: unknown,
  _mode: 'main' | 'main-serialized' | 'worker',
): void {
  state.additionalData = value || undefined;
  state.additionalDataSerialized = undefined;
}

export function assertCloneableBuildInfo(
  _buildInfo: Record<string, unknown>,
  _loaderRequest?: string,
): void {}
