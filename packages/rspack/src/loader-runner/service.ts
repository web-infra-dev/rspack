import { createRequire } from 'node:module';
import path from 'node:path';
import { MessageChannel, SHARE_ENV } from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { attachRpcServer, deserializeError } from './channel';
import {
  checkCloneableProps,
  RequestType,
  type WorkerArgs,
  type WorkerRpcNotification,
  type WorkerRpcRequest,
  type WorkerRunResult,
} from './protocol';

export { RequestType };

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

export type HandleIncomingRequest = (
  requestType: RequestType,
  ...args: any[]
) => any;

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
