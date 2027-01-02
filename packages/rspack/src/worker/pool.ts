import { createRequire } from 'node:module';
import { availableParallelism } from 'node:os';
import path from 'node:path';
import { SHARE_ENV, threadId } from 'node:worker_threads';
import { closeJsTaskPool, ensureJsTaskPool } from '@rspack/binding';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import type { Compiler } from '../Compiler';
import { IS_NODE_WASI_BINDING } from '../util/bindingTarget';
import type { WorkerThreadData } from './types';

export function getOwnerThreadId(): number {
  return IS_NODE_WASI_BINDING ? 0 : threadId;
}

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

export async function createWorkerTinypool(
  filename: string,
  workerData?: Record<string, unknown>,
): Promise<Tinypool> {
  const { Tinypool } = await import('tinypool');
  const configuredMaxWorkers = getMaxWorkers();
  const maxWorkersFromEnv = parseInt(
    process.env.RSPACK_LOADER_WORKER_THREADS || '',
    10,
  );
  const resolvedMaxWorkers =
    configuredMaxWorkers ||
    (maxWorkersFromEnv > 0 ? maxWorkersFromEnv : undefined) ||
    Math.max(availableParallelism() - 1, 1);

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

let poolId: string | undefined;

export function getWorkerPoolId(): string {
  if (!poolId) {
    const require = createRequire(import.meta.url);
    const { randomUUID } =
      require('node:crypto') as typeof import('node:crypto');
    poolId = randomUUID();
  }
  return poolId;
}

let pool: Promise<Tinypool> | undefined;

export function ensureWorkerPool(): Promise<Tinypool> {
  if (pool) {
    return pool;
  }
  const owner = getOwnerThreadId();
  const currentPoolId = getWorkerPoolId();
  ensureJsTaskPool(owner);
  let createdPool: Tinypool | undefined;
  pool = createWorkerTinypool('worker.js', {
    ownerThreadId: owner,
    poolId: currentPoolId,
  } satisfies WorkerThreadData)
    .then(async (workerPool) => {
      createdPool = workerPool;
      let warmingUp = true;
      let rejectWarmup: ((error: unknown) => void) | undefined;
      const warmupError = new Promise<never>((_resolve, reject) => {
        rejectWarmup = reject;
      });
      void warmupError.catch(() => {});

      // Keep a pool-level `error` listener both during warm-up and after:
      // Tinypool emits `error` on the pool whenever a worker without an active
      // Tinypool task fails (including sibling workers booting during warm-up,
      // and all native-MPMC tasks after warm-up).
      workerPool.on('error', (error: unknown) => {
        if (warmingUp) {
          rejectWarmup?.(error);
        }
      });

      const warmupRun = workerPool.run(undefined);
      void warmupRun.catch(() => {});
      try {
        await Promise.race([warmupRun, warmupError]);
      } finally {
        warmingUp = false;
      }
      return workerPool;
    })
    .catch(async (error) => {
      closeJsTaskPool(owner);
      if (createdPool) {
        await createdPool.destroy().catch(() => {});
      }
      throw error;
    });
  void pool.catch((error: unknown) => {
    console.warn('Failed to initialize worker pool:', error);
  });
  return pool;
}

const registeredWorkerPoolCompilers = new WeakSet<Compiler>();

export function registerWorkerPool(compiler: Compiler): void {
  if (IS_BROWSER || IS_NODE_WASI_BINDING) return;
  const ready = ensureWorkerPool();
  if (!registeredWorkerPoolCompilers.has(compiler)) {
    registeredWorkerPoolCompilers.add(compiler);
    compiler.hooks.make.tapPromise(
      { name: 'RspackJsTaskWorkerPool', stage: Number.NEGATIVE_INFINITY },
      async () => {
        await ready;
      },
    );
  }
}
