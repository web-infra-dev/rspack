import type { JsLoaderRunState } from '@rspack/binding';
import type { Compiler } from '../Compiler';

export function readAdditionalData(state: JsLoaderRunState): unknown {
  return state.additionalData;
}

export function setMaxWorkers(
  _value: number | undefined,
  _deprecated?: boolean,
): void {}

export function getMaxWorkers(): number | undefined {
  return undefined;
}

export function writeMainAdditionalData(
  state: JsLoaderRunState,
  value: unknown,
  _needsSerialization: boolean,
): void {
  state.additionalData = value ?? undefined;
  state.additionalDataSerialized = undefined;
}

export function serializeLoaderOptionsForParallel(
  _value: unknown,
  _loaderRequest: string,
  _rootKey?: string,
): { serialized?: Buffer; error?: string } {
  return {};
}

export function serializeCompilerLoaderOptionsForParallel(
  _loaderOptions: Record<string, unknown> | undefined,
): { serialized?: Buffer; unserializableKeys?: string[]; error?: string } {
  return {};
}

export function hasParallelLoaders(_compiler: Compiler): boolean {
  return false;
}

export function warnUnserializableBuildInfo(
  _compiler: Compiler,
  _buildInfo: Record<string, unknown>,
  _loaderRequest?: string,
): void {}

export function reportUnserializableCompilerLoaderOptions(
  _compiler: Compiler,
  _keys: string[],
  _error?: string,
): void {}

export function registerParallelLoader(_compiler: Compiler): void {}

export function getCompilerThreadId(): number {
  return 0;
}
