import { types } from 'node:util';
import type { Compiler } from '../../Compiler';
import type { JobRunner } from './protocol';

export type WorkerDefaultModule = Record<string, (...args: any[]) => any>;

type WorkerMethod<M, K extends keyof M> = Extract<
  M[K],
  (...args: never[]) => unknown
>;

type WorkerResult<M, K extends keyof M> = Awaited<
  ReturnType<WorkerMethod<M, K>>
>;

export interface WorkerOptions {
  numWorkers?: number;
  computeWorkerKey?: (
    method: string,
    ...args: any[]
  ) => string | null | undefined;
}

export interface WorkerTask<
  M extends Record<string, unknown> = WorkerDefaultModule,
  K extends keyof M & string = keyof M & string,
> {
  method: K;
  args: Parameters<WorkerMethod<M, K>>;
}

export interface WorkerRunOptions {
  transferList?: readonly ArrayBuffer[];
}

function snapshotTransferList(
  options: WorkerRunOptions | undefined,
): readonly ArrayBuffer[] | undefined {
  if (options === undefined) return undefined;
  if (options === null || typeof options !== 'object') {
    throw new TypeError("'options' must be an object");
  }
  if (Object.keys(options).some((key) => key !== 'transferList')) {
    throw new TypeError("'options' only supports 'transferList'");
  }
  const { transferList } = options;
  if (transferList === undefined) return undefined;
  if (!Array.isArray(transferList)) {
    throw new TypeError("'transferList' must be an array of ArrayBuffers");
  }
  const snapshot: ArrayBuffer[] = [...transferList];
  if (!snapshot.every((buffer) => types.isArrayBuffer(buffer))) {
    throw new TypeError("'transferList' only accepts ordinary ArrayBuffers");
  }
  if (new Set(snapshot).size !== snapshot.length) {
    throw new TypeError("'transferList' must not contain duplicate buffers");
  }
  return snapshot;
}

export class Worker<M extends Record<string, unknown> = WorkerDefaultModule> {
  readonly #runner: JobRunner;
  readonly #compiler: Compiler;
  readonly #module: string;
  readonly #computeWorkerKey: WorkerOptions['computeWorkerKey'];

  constructor(
    runner: JobRunner,
    compiler: Compiler,
    module: string,
    computeWorkerKey: WorkerOptions['computeWorkerKey'],
  ) {
    this.#runner = runner;
    this.#compiler = compiler;
    this.#module = module;
    this.#computeWorkerKey = computeWorkerKey;
  }

  run<K extends keyof M & string>(
    method: K,
    ...args: Parameters<WorkerMethod<M, K>>
  ): Promise<WorkerResult<M, K>>;
  run<K extends keyof M & string>(
    task: WorkerTask<M, K>,
    options?: WorkerRunOptions,
  ): Promise<WorkerResult<M, K>>;
  async run(
    methodOrTask: string | { method: string; args: unknown[] },
    ...rest: any[]
  ): Promise<any> {
    if (typeof methodOrTask === 'string') {
      return this.#runTask({ method: methodOrTask, args: rest }, undefined);
    }
    if (rest.length > 1) {
      throw new TypeError("'task' mode accepts at most one options argument");
    }
    return this.#runTask(methodOrTask, rest[0]);
  }

  #runTask(
    task: { method: string; args: unknown[] },
    options: WorkerRunOptions | undefined,
  ): Promise<unknown> {
    if (typeof task?.method !== 'string' || task.method.length === 0) {
      throw new TypeError("'task.method' must be a non-empty string");
    }
    if (!Array.isArray(task.args)) {
      throw new TypeError("'task.args' must be an array");
    }
    const { method } = task;
    const args = [...task.args];
    const transferList = snapshotTransferList(options);
    const key = this.#computeWorkerKey?.(method, ...args) ?? undefined;
    return this.#runner.run({
      compiler: this.#compiler,
      module: this.#module,
      method,
      args,
      transferList,
      key: key === undefined ? undefined : `${this.#module}\0${key}`,
    });
  }
}
