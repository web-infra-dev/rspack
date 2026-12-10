import { createRequire } from 'node:module';
import path from 'node:path';
import {
  MessageChannel,
  type MessagePort,
  SHARE_ENV,
} from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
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

export interface WorkerResponseMessage {
  type: 'response';
  id: number;
  data: any;
}

export interface WorkerResponseErrorMessage {
  type: 'response-error';
  id: number;
  error: WorkerError;
}

export interface WorkerRequestMessage {
  type: 'request';
  id: number;
  payload: WorkerRpcRequest;
}

export interface WorkerNotificationMessage {
  type: 'notification';
  payload: WorkerRpcNotification;
}

export interface WorkerNotificationErrorMessage {
  type: 'notification-error';
  error: WorkerError;
}

export interface WorkerRequestSyncMessage {
  type: 'request-sync';
  id: number;
  payload: WorkerRpcRequest;
  sharedBuffer: SharedArrayBuffer;
  responsePort?: MessagePort;
}

export interface WorkerDrainMessage {
  type: 'drain';
  id: number;
}

export type WorkerClientMessage =
  | WorkerResponseMessage
  | WorkerResponseErrorMessage
  | WorkerNotificationErrorMessage;

export type WorkerServerMessage =
  | WorkerRequestMessage
  | WorkerRequestSyncMessage
  | WorkerNotificationMessage
  | WorkerDrainMessage;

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

type SerializedAggregateErrorMember =
  | {
      __internal__type: 'error';
      value: WorkerError;
    }
  | {
      __internal__type: 'value';
      value: unknown;
    };

export type WorkerError = Error & {
  __internal__isAggregateError?: boolean;
  errors?: unknown;
};

function serializeAggregateErrorMember(
  value: unknown,
): SerializedAggregateErrorMember {
  return value instanceof Error
    ? {
        __internal__type: 'error',
        value: serializeErrorWithoutCloneCheck(value),
      }
    : {
        __internal__type: 'value',
        value,
      };
}

function serializeErrorWithoutCloneCheck(error: unknown): WorkerError {
  if (
    error instanceof Error ||
    (error && typeof error === 'object' && 'message' in error)
  ) {
    // Consider object with message property as an error
    const serializedError = {
      ...error,
      name: (error as Error).name,
      stack: (error as Error).stack,
      message: (error as Error).message,
    } as WorkerError;
    if (error instanceof AggregateError) {
      serializedError.__internal__isAggregateError = true;
      serializedError.errors = error.errors.map(serializeAggregateErrorMember);
    } else {
      delete serializedError.__internal__isAggregateError;
    }
    return serializedError;
  }

  if (typeof error === 'string') {
    return {
      name: 'Error',
      message: error,
    };
  }

  throw new Error(
    'Failed to serialize error, only string, Error instances and objects with a message property are supported',
  );
}

export function serializeError(error: unknown): WorkerError {
  try {
    const serializedError = serializeErrorWithoutCloneCheck(error);
    structuredClone(serializedError);
    return serializedError;
  } catch (serializationError) {
    const reason =
      serializationError instanceof Error
        ? serializationError.message
        : 'unknown reason';
    return serializeErrorWithoutCloneCheck(
      new Error(`Failed to serialize error: ${reason}`),
    );
  }
}

function deserializeAggregateErrorMember(
  member: SerializedAggregateErrorMember,
): unknown {
  return member.__internal__type === 'error'
    ? deserializeError(member.value)
    : member.value;
}

export function deserializeError(error: WorkerError): WorkerError {
  const { __internal__isAggregateError, errors, ...properties } = error;
  const shouldDeserializeAsAggregate =
    __internal__isAggregateError === true && Array.isArray(errors);
  const deserializedError = (
    shouldDeserializeAsAggregate
      ? new AggregateError(
          errors.map(deserializeAggregateErrorMember),
          error.message,
        )
      : new Error(error.message)
  ) as WorkerError;
  Object.assign(deserializedError, properties);
  if (!shouldDeserializeAsAggregate && errors !== undefined) {
    deserializedError.errors = errors;
  }
  return deserializedError;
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

  let mainSyncPort: MessagePort | undefined;
  let activeRequests = 0;
  let pendingDrains: number[] | undefined;

  const flushDrains = () => {
    if (activeRequests > 0 || !pendingDrains || pendingDrains.length === 0) {
      return;
    }
    const ids = pendingDrains;
    pendingDrains = undefined;
    for (const id of ids) {
      try {
        mainPort.postMessage({
          type: 'response',
          id,
          data: undefined,
        } satisfies WorkerResponseMessage);
      } catch {}
    }
  };

  let rejectMessageError!: (error: unknown) => void;
  const messageErrorPromise = new Promise<never>((_resolve, reject) => {
    rejectMessageError = reject;
  });
  void messageErrorPromise.catch(() => {});

  mainPort.on('messageerror', rejectMessageError);
  mainPort.on('message', (message: WorkerServerMessage) => {
    if (message.type === 'drain') {
      if (activeRequests === 0) {
        try {
          mainPort.postMessage({
            type: 'response',
            id: message.id,
            data: undefined,
          } satisfies WorkerResponseMessage);
        } catch {}
      } else {
        (pendingDrains ??= []).push(message.id);
      }
      return;
    }

    if (message.type === 'notification') {
      // Process notifications before the next request or task completion.
      try {
        options.handleIncomingRequest(
          message.payload.requestType,
          ...message.payload.data,
        );
      } catch (error) {
        try {
          mainPort.postMessage({
            type: 'notification-error',
            error: serializeError(error),
          } satisfies WorkerNotificationErrorMessage);
        } catch {}
      }
      return;
    }

    if (message.type === 'request') {
      activeRequests++;
      Promise.resolve()
        .then(() =>
          options.handleIncomingRequest(
            message.payload.requestType,
            ...message.payload.data,
          ),
        )
        .then(
          (result) => {
            try {
              mainPort.postMessage({
                type: 'response',
                id: message.id,
                data: result,
              } satisfies WorkerResponseMessage);
            } catch (postError) {
              try {
                mainPort.postMessage({
                  type: 'response-error',
                  id: message.id,
                  error: serializeError(postError),
                } satisfies WorkerResponseErrorMessage);
              } catch {}
            } finally {
              activeRequests--;
              flushDrains();
            }
          },
          (error) => {
            try {
              mainPort.postMessage({
                type: 'response-error',
                id: message.id,
                error: serializeError(error),
              } satisfies WorkerResponseErrorMessage);
            } catch {}
            activeRequests--;
            flushDrains();
          },
        );
      return;
    }

    if (message.type === 'request-sync') {
      // Sync requests use the regular port to preserve ordering. The first
      // request also transfers the port used for all sync replies to this task.
      if (message.responsePort) {
        mainSyncPort?.close();
        mainSyncPort = message.responsePort;
      }
      const responsePort = mainSyncPort!;
      const sharedBufferView = new Int32Array(message.sharedBuffer);
      try {
        const result = options.handleIncomingRequest(
          message.payload.requestType,
          ...message.payload.data,
        );
        responsePort.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      } catch (error) {
        try {
          responsePort.postMessage({
            type: 'response-error',
            id: message.id,
            error: serializeError(error),
          } satisfies WorkerResponseErrorMessage);
        } catch {}
      } finally {
        // If `Atomics.wait` on the worker side is called after this
        // `Atomics.add` call, `Atomics.wait` will return immediately
        // without putting the worker to sleep.
        Atomics.add(sharedBufferView, 0, 1);

        // Otherwise, if `Atomics.wait` is called before this `Atomics.add` call,
        // we use `Atomics.notify` to wake up the worker instead.
        Atomics.notify(sharedBufferView, 0, Number.POSITIVE_INFINITY);
      }
    }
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
    pendingDrains = undefined;
    mainSyncPort?.close();
    mainPort.close();
  }
};
