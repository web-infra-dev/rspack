import { availableParallelism } from 'node:os';
import path from 'node:path';
import { Worker as NodeWorker } from 'node:worker_threads';
import { InlineRunner } from './InlineRunner';
import {
  createEndingError,
  decodeError,
  type JobMessage,
  type JobRunner,
  type ResponseMessage,
  toError,
  toPostError,
  type WorkerJob,
} from './protocol';

const IDLE_TIMEOUT = 30_000;
const END_TIMEOUT = 1_000;
const MAX_RETRIES = 3;

export interface ThreadPoolUser {
  readonly building: boolean;
  readonly keepAlive: boolean;
}

interface Call {
  id: number;
  job: WorkerJob;
  retries: number;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
}

interface Thread {
  id: number;
  worker: NodeWorker;
  used: boolean;
  exiting: boolean;
  call?: Call;
  module?: string;
  error?: Error;
  idleTimer?: NodeJS.Timeout;
}

let sharedPool: ThreadPool | undefined;

export function getThreadCount(numWorkers: number): number {
  return Math.min(
    Math.floor(numWorkers),
    Math.max(availableParallelism() - 1, 0),
  );
}

function isIdle(thread: Thread): boolean {
  return thread.call === undefined && !thread.exiting;
}

function isOutOfMemory(error: Error | undefined): boolean {
  return (
    (error as NodeJS.ErrnoException | undefined)?.code ===
    'ERR_WORKER_OUT_OF_MEMORY'
  );
}

export class ThreadPool implements JobRunner {
  readonly #users = new Set<WeakRef<ThreadPoolUser>>();
  readonly #threads = new Set<Thread>();
  readonly #threadByKey = new Map<string, Thread>();
  readonly #queue: Call[] = [];
  readonly #fallback = new InlineRunner({ clone: true });
  #max = 0;
  #nextThreadId = 1;
  #nextCallId = 1;
  #keepAlive = false;
  #ending = false;

  static join(user: ThreadPoolUser): ThreadPool {
    sharedPool ??= new ThreadPool();
    sharedPool.#users.add(new WeakRef(user));
    sharedPool.updateKeepAlive();
    return sharedPool;
  }

  grow(max: number): void {
    this.#max = Math.max(this.#max, max);
  }

  run(job: WorkerJob): Promise<unknown> {
    if (this.#ending) return Promise.reject(createEndingError());
    return new Promise((resolve, reject) => {
      this.#queue.push({
        id: this.#nextCallId++,
        job,
        retries: 0,
        resolve,
        reject,
      });
      this.#dispatch();
    });
  }

  updateKeepAlive(): void {
    const keepAlive = this.#liveUsers().some((user) => user.keepAlive);
    if (keepAlive === this.#keepAlive) return;
    this.#keepAlive = keepAlive;
    for (const thread of this.#threads) {
      if (isIdle(thread)) this.#idle(thread);
    }
  }

  endBuild(user: ThreadPoolUser, watching: boolean): void {
    const othersBuilding = this.#liveUsers().some(
      (other) => other !== user && other.building,
    );
    if (othersBuilding) return;
    const threads = [...this.#threads];
    if (watching && threads.some((thread) => thread.used)) {
      for (const thread of threads) {
        if (!thread.used && isIdle(thread)) this.#terminate(thread);
      }
    }
    for (const thread of threads) thread.used = false;
  }

  leave(user: ThreadPoolUser): Promise<void> {
    for (const ref of this.#users) {
      if (ref.deref() === user) this.#users.delete(ref);
    }
    if (this.#liveUsers().length > 0) {
      this.updateKeepAlive();
      return Promise.resolve();
    }
    return this.#end();
  }

  #liveUsers(): ThreadPoolUser[] {
    const users: ThreadPoolUser[] = [];
    for (const ref of this.#users) {
      const user = ref.deref();
      if (user) users.push(user);
      else this.#users.delete(ref);
    }
    return users;
  }

  async #end(): Promise<void> {
    this.#ending = true;
    if (sharedPool === this) sharedPool = undefined;
    for (const call of this.#queue.splice(0)) call.reject(createEndingError());
    const exits: Promise<void>[] = [];
    for (const thread of this.#threads) {
      exits.push(
        new Promise((resolve) => {
          thread.worker.once('exit', () => resolve());
        }),
      );
      thread.worker.ref();
      if (isIdle(thread)) this.#terminate(thread);
    }
    const deadline = setTimeout(() => {
      for (const thread of this.#threads) this.#terminate(thread);
    }, END_TIMEOUT);
    await Promise.all([...exits, this.#fallback.end()]);
    clearTimeout(deadline);
  }

  #dispatch(): void {
    let index = 0;
    while (index < this.#queue.length && this.#hasCapacity()) {
      const call = this.#queue[index];
      try {
        const thread = this.#acquire(call.job);
        if (thread === undefined) {
          index++;
          continue;
        }
        this.#queue.splice(index, 1);
        this.#send(thread, call);
      } catch (error) {
        this.#queue.splice(index, 1);
        call.reject(toError(error));
      }
    }
  }

  #hasCapacity(): boolean {
    if (this.#threads.size < this.#max) return true;
    for (const thread of this.#threads) {
      if (isIdle(thread)) return true;
    }
    return false;
  }

  #acquire({ module, key }: WorkerJob): Thread | undefined {
    const bound = key === undefined ? undefined : this.#threadByKey.get(key);
    if (bound !== undefined) return isIdle(bound) ? bound : undefined;
    let idle: Thread | undefined;
    for (const thread of this.#threads) {
      if (!isIdle(thread)) continue;
      if (thread.module === module) return thread;
      idle ??= thread;
    }
    if (idle !== undefined) return idle;
    return this.#threads.size < this.#max ? this.#spawn() : undefined;
  }

  #spawn(): Thread {
    const worker = new NodeWorker(
      path.resolve(import.meta.dirname, 'compilerWorker.js'),
    );
    const thread: Thread = {
      id: this.#nextThreadId++,
      worker,
      used: false,
      exiting: false,
    };
    const fail = (error: unknown) => {
      thread.error = toError(error);
      this.#terminate(thread);
    };
    worker.on('message', (message: ResponseMessage) => {
      this.#settle(thread, message);
    });
    worker.on('error', fail);
    worker.on('messageerror', fail);
    worker.on('exit', (code) => this.#exit(thread, code));
    this.#threads.add(thread);
    return thread;
  }

  #send(thread: Thread, call: Call): void {
    const { module, method, args, key, transferList } = call.job;
    clearTimeout(thread.idleTimer);
    thread.call = call;
    thread.module = module;
    thread.used = true;
    if (key !== undefined) this.#threadByKey.set(key, thread);
    thread.worker.ref();
    try {
      thread.worker.postMessage(
        [call.id, module, method, args] satisfies JobMessage,
        transferList,
      );
    } catch (error) {
      thread.call = undefined;
      this.#idle(thread);
      call.reject(toPostError(error));
    }
  }

  #settle(thread: Thread, message: ResponseMessage): void {
    const { call } = thread;
    if (!call || !Array.isArray(message) || message[0] !== call.id) return;
    thread.call = undefined;
    if (message[1]) call.resolve(message[2]);
    else call.reject(decodeError(message[2]));
    if (this.#ending) {
      this.#terminate(thread);
      return;
    }
    if (thread.exiting) return;
    this.#idle(thread);
    this.#dispatch();
  }

  #idle(thread: Thread): void {
    clearTimeout(thread.idleTimer);
    thread.worker.unref();
    if (this.#keepAlive) return;
    thread.idleTimer = setTimeout(() => this.#terminate(thread), IDLE_TIMEOUT);
    thread.idleTimer.unref();
  }

  #terminate(thread: Thread): void {
    clearTimeout(thread.idleTimer);
    thread.exiting = true;
    void thread.worker.terminate();
  }

  #exit(thread: Thread, code: number): void {
    clearTimeout(thread.idleTimer);
    this.#threads.delete(thread);
    for (const [key, owner] of this.#threadByKey) {
      if (owner === thread) this.#threadByKey.delete(key);
    }
    if (thread.call) {
      const cause = thread.error ? `: ${thread.error.message}` : '';
      this.#recover(
        thread.call,
        new Error(
          `Worker ${thread.id} exited with code ${code} during ${thread.call.job.method}${cause}`,
        ),
        isOutOfMemory(thread.error),
      );
    }
    if (!this.#ending) this.#dispatch();
  }

  #recover(call: Call, error: Error, outOfMemory: boolean): void {
    const { job } = call;
    if (this.#ending || job.transferList?.length) {
      call.reject(error);
      return;
    }
    if (call.retries < MAX_RETRIES) {
      call.retries++;
      this.#queue.push(call);
      return;
    }
    if (outOfMemory) {
      call.reject(error);
      return;
    }
    call.resolve(this.#fallback.run(job));
    try {
      job.compiler
        .getInfrastructureLogger('WorkerFarm')
        .error(`${error.message}; the call ran on the main thread instead`);
    } catch {
      return;
    }
  }
}
