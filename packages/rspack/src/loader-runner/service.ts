import { createRequire } from 'node:module';
import path from 'node:path';
import { MessageChannel, type MessagePort } from 'node:worker_threads';
import type { JsLoaderContext } from '@rspack/binding';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { isNil } from '../util';
import { extractLoaderName } from './utils';

const require = createRequire(import.meta.url);

function serializeLoaderValue(value: unknown): Buffer | undefined {
  if (IS_BROWSER || process.env.WASM) return undefined;
  const { serialize } = require('node:v8') as typeof import('node:v8');
  try {
    return serialize(value);
  } catch {
    // Functions and other non-serializable values stay on the main thread
    // unless a later parallel loader actually needs them.
    return undefined;
  }
}

function deserializeLoaderValue(bytes: Buffer): unknown {
  const { deserialize } = require('node:v8') as typeof import('node:v8');
  return deserialize(bytes);
}

export function readAdditionalData(context: JsLoaderContext): unknown {
  if (!isNil(context.additionalData)) return context.additionalData;
  if (context.additionalDataSerialized)
    return deserializeLoaderValue(context.additionalDataSerialized);
  return undefined;
}

export function writeAdditionalData(
  context: JsLoaderContext,
  value: unknown,
): void {
  context.additionalData = undefined;
  context.additionalDataSerialized = undefined;
  if (isNil(value)) return;
  context.additionalData = value;
  if (context.additionalDataNeedsSerialization)
    context.additionalDataSerialized = serializeLoaderValue(value);
}

let pool: Promise<Tinypool> | undefined;
const ensureLoaderWorkerPool = async (workerOptions?: {
  maxWorkers?: number;
}) => {
  if (pool) {
    return pool;
  }
  return (pool = import('tinypool').then(({ Tinypool }) => {
    const cpus = require('node:os').cpus().length;
    const availableThreads = Math.max(cpus - 1, 1);
    const maxWorkers = workerOptions?.maxWorkers
      ? Math.max(workerOptions.maxWorkers, 1)
      : undefined;
    const maxWorkersFromEnv = parseInt(
      process.env.RSPACK_LOADER_WORKER_THREADS || '',
      10,
    );

    const pool = new Tinypool({
      filename: path.resolve(import.meta.dirname, 'worker.js'),
      useAtomics: false,

      maxThreads: maxWorkers || maxWorkersFromEnv || availableThreads,
      minThreads: maxWorkers || maxWorkersFromEnv || availableThreads,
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

interface WorkerDoneMessage {
  type: 'done';
  data: WorkerArgs;
}

interface WorkerDoneErrorMessage {
  type: 'done-error';
  error: WorkerError;
}

export interface WorkerRequestMessage {
  type: 'request';
  id: number;

  requestType: RequestType;
  data: WorkerArgs;
}

export interface WorkerNotificationMessage {
  type: 'notification';
  requestType:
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
  data: WorkerArgs;
}

interface WorkerNotificationErrorMessage {
  type: 'notification-error';
  error: WorkerError;
}

export interface WorkerRequestSyncMessage {
  type: 'request-sync';
  id: number;

  requestType: RequestSyncType;
  data: WorkerArgs;
  sharedBuffer: SharedArrayBuffer;
  responsePort?: MessagePort;
}
export type WorkerMessage =
  | WorkerResponseMessage
  | WorkerDoneMessage
  | WorkerRequestMessage
  | WorkerNotificationMessage
  | WorkerNotificationErrorMessage
  | WorkerResponseErrorMessage
  | WorkerDoneErrorMessage
  | WorkerRequestSyncMessage;

export function isWorkerResponseMessage(
  message: WorkerMessage,
): message is WorkerResponseMessage {
  return message.type === 'response';
}

function isWorkerDoneMessage(
  message: WorkerMessage,
): message is WorkerDoneMessage {
  return message.type === 'done';
}

function isWorkerDoneErrorMessage(
  message: WorkerMessage,
): message is WorkerDoneErrorMessage {
  return message.type === 'done-error';
}

function isWorkerRequestMessage(
  message: WorkerMessage,
): message is WorkerRequestMessage {
  return message.type === 'request';
}

function isWorkerRequestSyncMessage(
  message: WorkerMessage,
): message is WorkerRequestSyncMessage {
  return message.type === 'request-sync';
}

export function isWorkerResponseErrorMessage(
  message: WorkerMessage,
): message is WorkerResponseErrorMessage {
  return message.type === 'response-error';
}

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

export enum RequestSyncType {
  WaitForPendingRequest = 'WaitForPendingRequest',
}

export type HandleIncomingRequest = (
  requestType: RequestType,
  ...args: any[]
) => any;

// content, sourceMap, additionalData
type WorkerArgs = any[];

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
  workerOptions?: { maxWorkers?: number },
) =>
  ensureLoaderWorkerPool(workerOptions).then((pool) => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    let mainSyncPort: MessagePort | undefined;
    return new Promise<WorkerArgs>((resolve, reject) => {
      const handleError = (error: any) => {
        mainPort.close();
        mainSyncPort?.close();
        reject(error);
      };
      let pendingRequests: Map<number, Promise<any>> | undefined;
      // Keep settled results available for a later synchronous read by ID.
      let activeRequests = 0;

      function finishTask(message: WorkerDoneMessage | WorkerDoneErrorMessage) {
        mainPort.close();
        mainSyncPort?.close();
        if (message.type === 'done') {
          resolve(message.data);
        } else {
          reject(deserializeError(message.error));
        }
      }

      mainPort.on('message', (message: WorkerMessage) => {
        if (isWorkerDoneMessage(message) || isWorkerDoneErrorMessage(message)) {
          if (pendingRequests && activeRequests > 0) {
            Promise.allSettled(pendingRequests.values()).then(() =>
              finishTask(message),
            );
          } else {
            finishTask(message);
          }
        } else if (message.type === 'notification') {
          // Process notifications before the next request or task completion.
          try {
            options.handleIncomingRequest(message.requestType, ...message.data);
          } catch (error) {
            mainPort.postMessage({
              type: 'notification-error',
              error: serializeError(error),
            } satisfies WorkerNotificationErrorMessage);
          }
        } else if (isWorkerRequestMessage(message)) {
          activeRequests++;
          (pendingRequests ??= new Map()).set(
            message.id,
            Promise.resolve()
              .then(() =>
                options.handleIncomingRequest(
                  message.requestType,
                  ...message.data,
                ),
              )
              .then((result) => {
                mainPort.postMessage({
                  type: 'response',
                  id: message.id,
                  data: result,
                } satisfies WorkerResponseMessage);
                activeRequests--;
                return result;
              })
              .catch((error) => {
                activeRequests--;
                mainPort.postMessage({
                  type: 'response-error',
                  id: message.id,
                  error: serializeError(error),
                } satisfies WorkerResponseErrorMessage);
              }),
          );
        } else if (isWorkerRequestSyncMessage(message)) {
          void handleSyncRequest(message);
        }
      });
      mainPort.on('messageerror', handleError);

      async function handleSyncRequest(message: WorkerRequestSyncMessage) {
        // Sync requests use the regular port to preserve ordering. The first
        // request also transfers the port used for all sync replies to this task.
        const responsePort = (mainSyncPort ??= message.responsePort!);
        const { sharedBuffer } = message;
        const sharedBufferView = new Int32Array(sharedBuffer);

        let result: any;
        try {
          switch (message.requestType) {
            case RequestSyncType.WaitForPendingRequest: {
              const id = message.data[0];
              const pendingRequest = pendingRequests?.get(id);
              if (!pendingRequest) {
                throw new Error(`Unknown pending request: ${id}`);
              }
              result = await pendingRequest;
              break;
            }
            default:
              throw new Error(`Unknown request type: ${message.requestType}`);
          }

          responsePort.postMessage({
            type: 'response',
            id: message.id,
            data: result,
          } satisfies WorkerResponseMessage);
        } catch (e: unknown) {
          responsePort.postMessage({
            type: 'response-error',
            id: message.id,
            error: serializeError(e),
          } satisfies WorkerResponseErrorMessage);
        }

        // If `Atomics.wait` on the worker side is called after this
        // `Atomics.add` call, `Atomics.wait` will return immediately
        // without putting the worker to sleep.
        Atomics.add(sharedBufferView, 0, 1);

        // Otherwise, if `Atomics.wait` is called before this `Atomics.add` call,
        // we use `Atomics.notify` to wake up the worker instead.
        Atomics.notify(sharedBufferView, 0, Number.POSITIVE_INFINITY);
      }

      pool
        .run(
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
        )
        .catch((error) => {
          // Only inspect the task when sending it fails. Checking every task
          // eagerly would clone its content and source map an extra time.
          if (error?.name === 'DataCloneError') {
            try {
              checkCloneableProps(task, loaderRequest);
            } catch (cloneError) {
              handleError(cloneError);
              return;
            }
          }
          handleError(error);
        });
    });
  });
