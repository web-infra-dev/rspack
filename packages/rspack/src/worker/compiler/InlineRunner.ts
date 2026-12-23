import { createRequire } from 'node:module';
import {
  callExport,
  createEndingError,
  decodeError,
  encodeError,
  type JobRunner,
  toPostError,
  type WorkerJob,
} from './protocol';

const require = createRequire(import.meta.url);

export class InlineRunner implements JobRunner {
  readonly #clone: boolean;
  readonly #running = new Set<Promise<unknown>>();
  #ending?: Promise<void>;

  constructor({ clone }: { clone: boolean }) {
    this.#clone = clone;
  }

  run(job: WorkerJob): Promise<unknown> {
    if (this.#ending) return Promise.reject(createEndingError());
    const running = this.#call(job).finally(() => {
      this.#running.delete(running);
    });
    this.#running.add(running);
    return running;
  }

  end(): Promise<void> {
    this.#ending ??= Promise.allSettled(this.#running).then(() => {});
    return this.#ending;
  }

  async #call({ compiler, module, method, args }: WorkerJob): Promise<unknown> {
    const input = this.#clone ? cloneArguments(args) : args;
    try {
      const value = await callExport(
        require(module),
        module,
        method,
        input,
        Object.freeze({ webpack: compiler.webpack }),
      );
      return this.#clone ? structuredClone(value) : value;
    } catch (error) {
      throw decodeError(encodeError(error));
    }
  }
}

function cloneArguments(args: unknown[]): unknown[] {
  try {
    return structuredClone(args);
  } catch (error) {
    throw toPostError(error);
  }
}
