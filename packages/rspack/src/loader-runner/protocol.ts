import { createRequire } from 'node:module';
import type {
  CompilationId,
  CompilerId,
  JsLoaderRunState,
} from '@rspack/binding';
import type { LogTypeEnum } from '../logging/Logger';
import { isNil } from '../util';
import { extractLoaderName } from './utils';

const require = createRequire(import.meta.url);

export const SHARED_POOL_MESSAGE_KEY = '__rspackSharedLoaderPool';
export const BRIDGE_CONNECT_KEY = '__rspackLoaderBridgeConnect';

export enum RequestType {
  EmitDiagnostic = 'EmitDiagnostic',
  TakeModuleExecutionResult = 'TakeModuleExecutionResult',
  FlushLogs = 'FlushLogs',
  CompilationGetHash = 'CompilationGetHash',
  CompilationGetPath = 'CompilationGetPath',
  CompilationGetPathWithInfo = 'CompilationGetPathWithInfo',
  CompilationGetAssetPath = 'CompilationGetAssetPath',
  CompilationGetAssetPathWithInfo = 'CompilationGetAssetPathWithInfo',
}

export interface WorkerLogEntry {
  name: string;
  type: LogTypeEnum;
  args: any[];
}

export interface WorkerRpcRequest {
  compilerId: CompilerId;
  compilationId: CompilationId;
  requestType: RequestType;
  data: any[];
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

const readablePath = (path: string) =>
  path
    .replace(/^loaderContext\._module\.buildInfo/, 'module.buildInfo')
    .replace(/^loaderContext\.loaders\.\d+\.options/, 'options')
    .replace(/^loaderContext\.?/, '');

export function checkCloneableProps(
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
      .map((item) => `  ${readablePath(item.path)}: ${item.reason}`)
      .join('\n');

    throw new Error(
      `${loaderName} cannot run with \`parallel: true\`. A parallel loader runs in a worker thread and receives its loader context through a structured clone, so the loader options and the custom \`module.buildInfo\` fields the module already carries all have to be cloneable:\n${details}\nEither remove \`parallel\` from this loader, or keep the value above out of the loader options and \`module.buildInfo\`.`,
    );
  }
}

export function serializeLoaderOptionsForParallel(
  value: unknown,
  loaderRequest: string,
  rootKey = 'options',
): { serialized?: Buffer; error?: string } {
  if (IS_BROWSER || process.env.WASM) return {};
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return { serialized: serialize(value) };
  } catch (error) {
    try {
      checkCloneableProps({ [rootKey]: value }, loaderRequest);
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

export function serializeCompilerLoaderOptionsForParallel(
  loaderOptions: Record<string, unknown> | undefined,
): { serialized?: Buffer; error?: string } {
  if (!loaderOptions) return {};
  return serializeLoaderOptionsForParallel(loaderOptions, '', 'options.loader');
}

export function serializeLoaderValue(value: unknown): Buffer | undefined {
  if (IS_BROWSER || process.env.WASM) return undefined;
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return serialize(value);
  } catch {
    // Non-cloneable values stay on the main thread unless a parallel loader consumes them.
    return undefined;
  }
}

export function serializeLoaderValueOrThrow(value: unknown): Buffer {
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return serialize(value);
  } catch (error) {
    throw new Error(
      'additionalData cannot be transferred to a parallel loader because it is not structured-cloneable.',
      { cause: error },
    );
  }
}

export function deserializeLoaderValue(bytes: Buffer): unknown {
  const { deserialize } = require('node:v8') as typeof import('node:v8');
  return deserialize(bytes);
}

export function readAdditionalData(state: JsLoaderRunState): unknown {
  if (!isNil(state.additionalData)) return state.additionalData;
  if (state.additionalDataSerialized) {
    return deserializeLoaderValue(state.additionalDataSerialized);
  }
  return undefined;
}

export function writeMainAdditionalData(
  state: JsLoaderRunState,
  value: unknown,
  needsSerialization: boolean,
): void {
  state.additionalData = undefined;
  state.additionalDataSerialized = undefined;
  if (isNil(value)) return;
  state.additionalData = value;
  if (needsSerialization) {
    state.additionalDataSerialized = serializeLoaderValue(value);
  }
}

export function writeWorkerAdditionalData(
  state: JsLoaderRunState,
  value: unknown,
): void {
  state.additionalData = undefined;
  state.additionalDataSerialized = undefined;
  if (isNil(value)) return;
  state.additionalDataSerialized = serializeLoaderValueOrThrow(value);
}
