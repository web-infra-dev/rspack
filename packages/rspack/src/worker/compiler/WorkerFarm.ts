import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Compiler } from '../../Compiler';
import { InlineRunner } from './InlineRunner';
import type { JobRunner } from './protocol';
import { getThreadCount, ThreadPool, type ThreadPoolUser } from './ThreadPool';
import { Worker, type WorkerOptions } from './Worker';

const PLUGIN_NAME = 'WorkerFarm';

function resolveWorkerPath(workerPath: string | URL): string {
  const value = typeof workerPath === 'string' ? workerPath : workerPath.href;
  const module = value.startsWith('file:') ? fileURLToPath(value) : value;
  if (!path.isAbsolute(module)) {
    throw new Error(`'workerPath' must be absolute, got '${module}'`);
  }
  return module;
}

export class WorkerFarm implements ThreadPoolUser {
  readonly #compiler: Compiler;
  #inline = new InlineRunner({ clone: false });
  #threads?: ThreadPool;
  #inlineWorkers = new Map<string, Worker>();
  #threadedWorkers = new Map<string, Worker>();
  #closed = false;
  #ending?: Promise<void>;
  building: boolean;
  keepAlive: boolean;

  constructor(compiler: Compiler) {
    this.#compiler = compiler;
    this.building = compiler.watching?.running ?? compiler.running;
    this.keepAlive = compiler.running;

    const endBuild = () => {
      this.#setState(false, compiler.watchMode);
      this.#threads?.endBuild(this, compiler.watchMode);
    };
    compiler.hooks.compile.tap(PLUGIN_NAME, () => this.#setState(true, true));
    compiler.hooks.done.tap(PLUGIN_NAME, endBuild);
    compiler.hooks.failed.tap(PLUGIN_NAME, endBuild);
    compiler.hooks.watchClose.tap(PLUGIN_NAME, () =>
      this.#setState(false, false),
    );
  }

  getWorker(
    workerPath: string | URL,
    { numWorkers = 0, computeWorkerKey }: WorkerOptions = {},
  ): Worker {
    const module = resolveWorkerPath(workerPath);
    if (typeof numWorkers !== 'number' || !(numWorkers >= 0)) {
      throw new TypeError(
        `'numWorkers' must be a non-negative number, got ${String(numWorkers)}`,
      );
    }
    const threadCount = getThreadCount(numWorkers);
    const workers =
      threadCount > 0 ? this.#threadedWorkers : this.#inlineWorkers;
    if (this.#closed) {
      const worker = computeWorkerKey ? undefined : workers.get(module);
      if (worker) return worker;
      throw new Error(
        'compiler.worker() cannot create a worker after compiler.close()',
      );
    }

    const runner = this.#getRunner(threadCount);
    if (computeWorkerKey) {
      return new Worker(runner, this.#compiler, module, computeWorkerKey);
    }
    let worker = workers.get(module);
    if (!worker) {
      worker = new Worker(runner, this.#compiler, module, undefined);
      workers.set(module, worker);
    }
    return worker;
  }

  close(): void {
    this.#closed = true;
  }

  end(): Promise<void> {
    this.#closed = true;
    this.#ending ??= Promise.all([
      this.#inline.end(),
      this.#threads?.leave(this),
    ]).then(() => {});
    return this.#ending;
  }

  reopen(): void {
    if (!this.#ending) return;
    this.#inline = new InlineRunner({ clone: false });
    this.#threads = undefined;
    this.#inlineWorkers = new Map();
    this.#threadedWorkers = new Map();
    this.#closed = false;
    this.#ending = undefined;
  }

  #getRunner(threadCount: number): JobRunner {
    if (threadCount === 0) return this.#inline;
    this.#threads ??= ThreadPool.join(this);
    this.#threads.grow(threadCount);
    return this.#threads;
  }

  #setState(building: boolean, keepAlive: boolean): void {
    this.building = building;
    this.keepAlive = keepAlive;
    this.#threads?.updateKeepAlive();
  }
}
