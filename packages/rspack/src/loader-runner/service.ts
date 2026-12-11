import { createRequire } from 'node:module';
import path from 'node:path';
import {
  MessageChannel,
  type MessagePort,
  SHARE_ENV,
} from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { deserializeError, serializeError } from '../util/worker/error';
import type {
  WorkerMessage,
  WorkerNotificationErrorMessage,
  WorkerRequestMessage,
  WorkerRequestSyncMessage,
  WorkerResponseErrorMessage,
  WorkerResponseMessage,
} from '../util/worker/types';
import type {
  HandleIncomingRequest,
  WorkerArgs,
  WorkerDoneErrorNotification,
  WorkerDoneNotification,
  WorkerRpcNotification,
  WorkerRpcRequest,
} from './protocol';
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

function isWorkerRequestMessage<TReq>(
  message: WorkerMessage<TReq, any, any>,
): message is WorkerRequestMessage<TReq> {
  return message.type === 'request';
}

function isWorkerRequestSyncMessage<TSyncReq>(
  message: WorkerMessage<any, TSyncReq, any>,
): message is WorkerRequestSyncMessage<TSyncReq> {
  return message.type === 'request-sync';
}

interface WorkerRpcServerHandlers<
  TReq = unknown,
  TSyncReq = TReq,
  TNotify = TReq,
> {
  onRequest?: (payload: TReq) => unknown;
  onSyncRequest?: (payload: TSyncReq) => unknown;
  onNotification?: (payload: TNotify) => void;
  onMessageError?: (error: unknown) => void;
  onClose?: () => void;
}

class WorkerRpcServer<TReq = unknown, TSyncReq = TReq, TNotify = TReq> {
  readonly #port: MessagePort;
  readonly #handlers: WorkerRpcServerHandlers<TReq, TSyncReq, TNotify>;
  #syncPort: MessagePort | undefined;
  #activeRequests = 0;
  #idleResolvers: (() => void)[] = [];
  #closed = false;

  constructor(
    port: MessagePort,
    handlers: WorkerRpcServerHandlers<TReq, TSyncReq, TNotify>,
  ) {
    this.#port = port;
    this.#handlers = handlers;

    port.on('message', (message: WorkerMessage<TReq, TSyncReq, TNotify>) => {
      if (this.#closed) return;
      if (message.type === 'notification') {
        try {
          this.#handlers.onNotification?.(message.payload);
        } catch (error) {
          if (!this.#closed) {
            this.#port.postMessage({
              type: 'notification-error',
              error: serializeError(error),
            } satisfies WorkerNotificationErrorMessage);
          }
        }
      } else if (isWorkerRequestMessage(message)) {
        this.#handleRequest(message);
      } else if (isWorkerRequestSyncMessage(message)) {
        void this.#handleSyncRequest(message);
      }
    });

    if (handlers.onMessageError) {
      port.on('messageerror', handlers.onMessageError);
    }

    port.once('close', () => {
      this.close();
    });
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  get activeRequests(): number {
    return this.#activeRequests;
  }

  whenIdle(): Promise<void> {
    if (this.#activeRequests === 0) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      this.#idleResolvers.push(resolve);
    });
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#syncPort?.close();
    this.#syncPort = undefined;
    this.#port.close();
    this.#handlers.onClose?.();
  }

  #flushIdleResolvers(): void {
    if (this.#idleResolvers.length === 0) return;
    const resolvers = this.#idleResolvers;
    this.#idleResolvers = [];
    for (const resolve of resolvers) {
      resolve();
    }
  }

  #handleRequest(message: WorkerRequestMessage<TReq>): void {
    this.#activeRequests++;
    Promise.resolve()
      .then(() => {
        if (!this.#handlers.onRequest) {
          throw new Error('No request handler registered');
        }
        return this.#handlers.onRequest(message.payload);
      })
      .then((result) => {
        if (this.#closed) return;
        this.#port.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      })
      .catch((error) => {
        if (this.#closed) return;
        this.#port.postMessage({
          type: 'response-error',
          id: message.id,
          error: serializeError(error),
        } satisfies WorkerResponseErrorMessage);
      })
      .finally(() => {
        this.#activeRequests--;
        if (this.#activeRequests === 0) {
          this.#flushIdleResolvers();
        }
      });
  }

  async #handleSyncRequest(
    message: WorkerRequestSyncMessage<TSyncReq>,
  ): Promise<void> {
    // Sync requests use the regular port to preserve ordering. The first
    // request also transfers the port used for all sync replies.
    const responsePort = (this.#syncPort ??= message.responsePort!);
    const sharedBufferView = new Int32Array(message.sharedBuffer);

    try {
      if (!this.#handlers.onSyncRequest) {
        throw new Error('No sync request handler registered');
      }
      const result = await this.#handlers.onSyncRequest(message.payload);
      if (!this.#closed) {
        responsePort.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      }
    } catch (error: unknown) {
      if (!this.#closed) {
        responsePort.postMessage({
          type: 'response-error',
          id: message.id,
          error: serializeError(error),
        } satisfies WorkerResponseErrorMessage);
      }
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

export function attachLoaderTaskServer(
  mainPort: MessagePort,
  handleIncomingRequest: HandleIncomingRequest,
): {
  server: WorkerRpcServer<
    WorkerRpcRequest,
    WorkerRpcRequest,
    WorkerRpcNotification
  >;
  promise: Promise<WorkerArgs>;
  handleError: (error: any) => void;
} {
  let settled = false;
  let hasNotificationError = false;
  let notificationError: unknown;
  let pendingCompletion:
    WorkerDoneNotification | WorkerDoneErrorNotification | undefined;
  let server!: WorkerRpcServer<
    WorkerRpcRequest,
    WorkerRpcRequest,
    WorkerRpcNotification
  >;
  let handleError!: (error: any) => void;

  const promise = new Promise<WorkerArgs>((resolve, reject) => {
    handleError = (error: any) => {
      if (settled) return;
      settled = true;
      server.close();
      reject(error);
    };

    function finishTask(
      message: WorkerDoneNotification | WorkerDoneErrorNotification,
    ) {
      if (settled) return;
      settled = true;
      server.close();
      if (hasNotificationError) {
        reject(notificationError);
      } else if (message.requestType === 'done') {
        resolve(message.data);
      } else {
        try {
          reject(deserializeError(message.data[0]));
        } catch (error) {
          reject(error);
        }
      }
    }

    server = new WorkerRpcServer<
      WorkerRpcRequest,
      WorkerRpcRequest,
      WorkerRpcNotification
    >(mainPort, {
      onNotification(payload) {
        if (
          payload.requestType === 'done' ||
          payload.requestType === 'done-error'
        ) {
          pendingCompletion = payload;
          if (server.activeRequests > 0) {
            void server.whenIdle().then(() => {
              if (!settled) {
                finishTask(payload);
              }
            });
          } else {
            finishTask(payload);
          }
          return;
        }
        // Process notifications before the next request or task completion.
        try {
          handleIncomingRequest(payload.requestType, ...payload.data);
        } catch (error) {
          if (!hasNotificationError) {
            hasNotificationError = true;
            notificationError = error;
          }
        }
      },
      onRequest(payload) {
        return handleIncomingRequest(payload.requestType, ...payload.data);
      },
      onSyncRequest(payload) {
        return handleIncomingRequest(payload.requestType, ...payload.data);
      },
      onMessageError: handleError,
      onClose() {
        if (!settled && !pendingCompletion) {
          settled = true;
          reject(new Error('Loader worker RPC channel closed'));
        }
      },
    });
  });

  return { server, promise, handleError };
}

export const run = async (
  loaderRequest: string,
  task: any,
  options: RunOptions & {
    handleIncomingRequest: HandleIncomingRequest;
  },
) =>
  ensureLoaderWorkerPool().then((pool) => {
    const { port1: mainPort, port2: workerPort } = new MessageChannel();
    const { promise, handleError } = attachLoaderTaskServer(
      mainPort,
      options.handleIncomingRequest,
    );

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

    return promise;
  });
