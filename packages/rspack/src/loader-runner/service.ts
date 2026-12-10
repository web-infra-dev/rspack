import { createRequire } from 'node:module';
import path from 'node:path';
import { MessageChannel, SHARE_ENV } from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { attachRpcServer, deserializeError, type WorkerError } from './channel';
import { extractLoaderName } from './utils';

const require = createRequire(import.meta.url);

let maxWorkers: number | undefined;
let deprecatedMaxWorkers: number | undefined;

export function setMaxWorkers(
  value: number | undefined,
  deprecated = false,
): void {
  const normalized =
    value === undefined ? undefined : Math.max(Math.trunc(value), 1);
  if (deprecated) {
    deprecatedMaxWorkers = normalized;
    return;
  }
  maxWorkers = normalized;
}

export function getMaxWorkers(): number | undefined {
  return maxWorkers ?? deprecatedMaxWorkers;
}

let pool: Promise<Tinypool> | undefined;
const ensureLoaderWorkerPool = async () => {
  if (pool) {
    return pool;
  }
  return (pool = import('tinypool').then(({ Tinypool }) => {
    const cpus = require('node:os').cpus().length;
    const availableThreads = Math.max(cpus - 1, 1);
    const configuredMaxWorkers = getMaxWorkers();
    const maxWorkersFromEnv = parseInt(
      process.env.RSPACK_LOADER_WORKER_THREADS || '',
      10,
    );
    const resolvedMaxWorkers =
      configuredMaxWorkers ||
      (maxWorkersFromEnv > 0 ? maxWorkersFromEnv : undefined) ||
      availableThreads;

    const pool = new Tinypool({
      filename: path.resolve(import.meta.dirname, 'worker.js'),
      runtime: 'worker_threads',
      // @ts-expect-error TODO: Remove when Tinypool types support SHARE_ENV (https://github.com/tinylibs/tinypool/issues/136).
      env: SHARE_ENV,
      useAtomics: false,

      maxThreads: resolvedMaxWorkers,
      minThreads: resolvedMaxWorkers,
      concurrentTasksPerWorker: 1,
    });

    return pool;
  }));
};

type RunOptions = Parameters<Tinypool['run']>[1];

export enum RequestType {
  AddDependency = 'AddDependency',
  AddContextDependency = 'AddContextDependency',
  AddMissingDependency = 'AddMissingDependency',
  AddBuildDependency = 'AddBuildDependency',
  GetDependencies = 'GetDependencies',
  GetContextDependencies = 'GetContextDependencies',
  GetMissingDependencies = 'GetMissingDependencies',
  ClearDependencies = 'ClearDependencies',
  Resolve = 'Resolve',
  GetResolve = 'GetResolve',
  GetLogger = 'GetLogger',
  EmitError = 'EmitError',
  EmitWarning = 'EmitWarning',
  EmitFile = 'EmitFile',
  EmitDiagnostic = 'EmitDiagnostic',
  SetCacheable = 'SetCacheable',
  ImportModule = 'ImportModule',
  UpdateLoaderObjects = 'UpdateLoaderObjects',
  UpdateBuildInfo = 'UpdateBuildInfo',
  CompilationGetPath = 'CompilationGetPath',
  CompilationGetPathWithInfo = 'CompilationGetPathWithInfo',
  CompilationGetAssetPath = 'CompilationGetAssetPath',
  CompilationGetAssetPathWithInfo = 'CompilationGetAssetPathWithInfo',
}

export type WorkerNotificationRequestType =
  | RequestType.AddDependency
  | RequestType.AddContextDependency
  | RequestType.AddMissingDependency
  | RequestType.AddBuildDependency
  | RequestType.ClearDependencies
  | RequestType.GetLogger
  | RequestType.EmitWarning
  | RequestType.EmitError
  | RequestType.UpdateLoaderObjects
  | RequestType.UpdateBuildInfo;

export type HandleIncomingRequest = (
  requestType: RequestType,
  ...args: any[]
) => any;

// content, sourceMap, additionalData
export type WorkerArgs = any[];

export interface WorkerRpcRequest {
  requestType: RequestType;
  data: WorkerArgs;
}

export interface WorkerRpcNotification {
  requestType: WorkerNotificationRequestType;
  data: WorkerArgs;
}

export type WorkerRunResult =
  | {
      ok: true;
      data: WorkerArgs;
    }
  | {
      ok: false;
      error: WorkerError;
    };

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

function checkCloneableProps(task: any, loaderRequest: string) {
  const found = [];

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
    const loaderName = extractLoaderName(loaderRequest);
    const details = found
      .map((item) => `  ${readablePath(item.path)}: ${item.reason}`)
      .join('\n');

    throw new Error(
      `${loaderName} cannot run with \`parallel: true\`. A parallel loader runs in a worker thread and receives its loader context through a structured clone, so the loader options and the custom \`module.buildInfo\` fields the module already carries all have to be cloneable:\n${details}\nEither remove \`parallel\` from this loader, or keep the value above out of the loader options and \`module.buildInfo\`.`,
    );
  }
}

export const run = async (
  loaderRequest: string,
  task: any,
  options: RunOptions & {
    handleIncomingRequest: HandleIncomingRequest;
  },
): Promise<WorkerArgs> => {
  const workerPool = await ensureLoaderWorkerPool();
  const { port1: mainPort, port2: workerPort } = new MessageChannel();

  let rejectMessageError!: (error: unknown) => void;
  const messageErrorPromise = new Promise<never>((_resolve, reject) => {
    rejectMessageError = reject;
  });
  void messageErrorPromise.catch(() => {});

  const server = attachRpcServer<
    WorkerRpcRequest,
    WorkerRpcRequest,
    WorkerRpcNotification
  >(mainPort, {
    onRequest: ({ requestType, data }) =>
      options.handleIncomingRequest(requestType, ...data),
    onSyncRequest: ({ requestType, data }) =>
      options.handleIncomingRequest(requestType, ...data),
    onNotification: ({ requestType, data }) =>
      options.handleIncomingRequest(requestType, ...data),
    onMessageError: rejectMessageError,
  });

  try {
    const runPromise = (
      workerPool.run(
        {
          ...task,
          // Internal worker data. Tinypool does not support passing `transferList` to
          // `new Worker(..)`
          workerData: { workerPort },
        },
        {
          ...options,
          transferList: [...(options?.transferList || []), workerPort],
        },
      ) as Promise<WorkerRunResult>
    ).catch((error) => {
      // Only inspect the task when sending it fails. Checking every task
      // eagerly would clone its content and source map an extra time.
      if (error?.name === 'DataCloneError') {
        checkCloneableProps(task, loaderRequest);
      }
      throw error;
    });

    const result = await Promise.race([runPromise, messageErrorPromise]);
    if (!result.ok) {
      throw deserializeError(result.error);
    }
    return result.data;
  } finally {
    server.close();
  }
};
