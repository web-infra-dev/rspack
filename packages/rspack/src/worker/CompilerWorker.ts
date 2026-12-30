import path from 'node:path';
import type { Compiler } from '../Compiler';
import { isWasmBinding } from '../util/isWasmBinding';
import { callWorkerModule } from './module';
import { runWorkerCall } from './pool';

export type CompilerWorkerModule = Record<string, (...args: any[]) => any>;

type WorkerMethod<M, K extends keyof M> = Extract<
  M[K],
  (...args: never[]) => unknown
>;

export interface CompilerWorkerOptions {
  numWorkers?: number;
}

export interface CompilerWorker<M extends object = CompilerWorkerModule> {
  run<K extends keyof M & string>(
    method: K,
    ...args: Parameters<WorkerMethod<M, K>>
  ): Promise<Awaited<ReturnType<WorkerMethod<M, K>>>>;
}

type RunCall = (
  module: string,
  method: string,
  args: unknown[],
) => Promise<unknown>;

function resolveWorkerPath(workerPath: string | URL): string {
  const value = String(workerPath);
  const module = value.startsWith('file:')
    ? process.getBuiltinModule('node:url').fileURLToPath(value)
    : value;
  if (!path.isAbsolute(module)) {
    throw new TypeError(`'workerPath' must be absolute, got '${module}'`);
  }
  return module;
}

function shouldRunInline(options: CompilerWorkerOptions): boolean {
  if (typeof options !== 'object' || options === null) {
    throw new TypeError("'options' must be an object");
  }
  const { numWorkers, ...unsupported } = options;
  const [option] = Object.keys(unsupported);
  if (option !== undefined) {
    throw new TypeError(`compiler.worker() does not support '${option}'`);
  }
  if (
    numWorkers !== undefined &&
    (typeof numWorkers !== 'number' || !(numWorkers >= 0))
  ) {
    throw new TypeError(
      `'numWorkers' must be a non-negative number, got ${String(numWorkers)}`,
    );
  }
  return numWorkers === 0 || IS_BROWSER || isWasmBinding();
}

export class CompilerWorkers {
  readonly #compiler: Compiler;
  readonly #inline = new Map<string, CompilerWorker>();
  readonly #threaded = new Map<string, CompilerWorker>();

  constructor(compiler: Compiler) {
    this.#compiler = compiler;
  }

  get(
    workerPath: string | URL,
    options: CompilerWorkerOptions = {},
  ): CompilerWorker {
    const module = resolveWorkerPath(workerPath);
    const inline = shouldRunInline(options);
    const workers = inline ? this.#inline : this.#threaded;
    let worker = workers.get(module);
    if (!worker) {
      worker = this.#create(module, inline ? this.#runInline : runWorkerCall);
      workers.set(module, worker);
    }
    return worker;
  }

  #create(module: string, runCall: RunCall): CompilerWorker {
    return {
      async run(method: string, ...args: unknown[]) {
        if (typeof method !== 'string' || method.length === 0) {
          throw new TypeError("'method' must be a non-empty string");
        }
        return runCall(module, method, args);
      },
    };
  }

  #runInline: RunCall = (module, method, args) =>
    callWorkerModule(module, method, args, this.#compiler);
}
