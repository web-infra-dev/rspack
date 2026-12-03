import { setMaxWorkers } from './loader-runner/service';

export interface WorkerPoolOptions {
  /**
   * Maximum number of worker threads used by the shared loader worker pool.
   * Must be a positive integer.
   * @default Math.max(os.cpus().length - 1, 1)
   */
  maxWorkers?: number;
}

export interface GlobalOptions {
  /**
   * Configuration for the shared loader worker pool.
   */
  workerPool?: WorkerPoolOptions;
}

function isObjectRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export function setGlobalOptions(options: GlobalOptions): void {
  if (!isObjectRecord(options)) {
    throw new TypeError('Expected global options to be an object.');
  }

  if (options.workerPool !== undefined) {
    if (!isObjectRecord(options.workerPool)) {
      throw new TypeError(
        'Expected `workerPool` global option to be an object.',
      );
    }

    if (Object.hasOwn(options.workerPool, 'maxWorkers')) {
      const { maxWorkers } = options.workerPool;
      if (maxWorkers === undefined) {
        setMaxWorkers(undefined);
      } else {
        if (
          typeof maxWorkers !== 'number' ||
          !Number.isInteger(maxWorkers) ||
          maxWorkers < 1
        ) {
          throw new RangeError(
            `Expected \`workerPool.maxWorkers\` to be a positive integer, received ${String(maxWorkers)}.`,
          );
        }
        setMaxWorkers(maxWorkers);
      }
    }
  }
}
