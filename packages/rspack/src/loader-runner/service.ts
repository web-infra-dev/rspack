import { createRequire } from 'node:module';
import path from 'node:path';
import {
  MessageChannel,
  type MessagePort,
  SHARE_ENV,
} from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { deserializeError } from '../util/worker/error';
import { WorkerRpcServer } from '../util/worker/server';
import type {
  HandleIncomingRequest,
  WorkerArgs,
  WorkerDoneErrorNotification,
  WorkerDoneNotification,
  WorkerRpcNotification,
  WorkerRpcRequest,
} from './protocol';
import { checkCloneableProps } from './utils';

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

export async function createLoaderTinypool(
  filename: string,
  workerData?: Record<string, unknown>,
): Promise<Tinypool> {
  const { Tinypool } = await import('tinypool');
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

  return new Tinypool({
    filename: path.resolve(import.meta.dirname, filename),
    runtime: 'worker_threads',
    // @ts-expect-error TODO: Remove when Tinypool types support SHARE_ENV (https://github.com/tinylibs/tinypool/issues/136).
    env: SHARE_ENV,
    useAtomics: false,

    maxThreads: resolvedMaxWorkers,
    minThreads: resolvedMaxWorkers,
    concurrentTasksPerWorker: 1,
    workerData,
  });
}

let pool: Promise<Tinypool> | undefined;
const ensureLoaderWorkerPool = () => {
  if (pool) {
    return pool;
  }
  return (pool = createLoaderTinypool('worker.js'));
};

type RunOptions = Parameters<Tinypool['run']>[1];

const formatWorkerTaskPath = (propPath: string) =>
  propPath
    .replace(/^loaderContext\._module\.buildInfo/, 'module.buildInfo')
    .replace(/^loaderContext\.loaders\.\d+\.options/, 'options')
    .replace(/^loaderContext\.?/, '');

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
            checkCloneableProps(task, loaderRequest, formatWorkerTaskPath);
          } catch (cloneError) {
            handleError(cloneError);
            return;
          }
        }
        handleError(error);
      });

    return promise;
  });
