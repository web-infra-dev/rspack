import { createRequire } from 'node:module';
import path from 'node:path';
import { SHARE_ENV } from 'node:worker_threads';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };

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
