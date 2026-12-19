import { type JsTask, subscribeJsTasks } from '@rspack/binding';
import { bindingHelpers } from '../util/bindingHelpers';
import type { JsTaskHandler, JsTaskType, WorkerThreadData } from './types';

type AnyTaskHandler = (task: JsTask) => Promise<unknown>;

export class WorkerTaskRegistry {
  readonly #handlers = new Map<JsTaskType, AnyTaskHandler>();

  register<T extends JsTaskType>(type: T, handler: JsTaskHandler<T>): this {
    if (this.#handlers.has(type)) {
      throw new Error(`JS task handler already registered for type: ${type}`);
    }
    this.#handlers.set(type, handler as AnyTaskHandler);
    return this;
  }

  dispatch(task: JsTask): Promise<unknown> {
    const handler = this.#handlers.get(task.type);
    if (!handler) {
      return Promise.reject(
        new Error(`No JS task handler registered for type: ${task.type}`),
      );
    }
    try {
      return Promise.resolve(handler(task));
    } catch (error) {
      return Promise.reject(error);
    }
  }
}

export function subscribeWorkerTasks(
  ownerThreadId: number,
  registry: WorkerTaskRegistry,
): void {
  subscribeJsTasks(
    ownerThreadId,
    (task) => registry.dispatch(task),
    bindingHelpers,
  );
}

export function getWorkerThreadData(): Partial<WorkerThreadData> | undefined {
  return (
    process as NodeJS.Process & {
      __tinypool_state__?: {
        workerData?: Partial<WorkerThreadData>;
      };
    }
  ).__tinypool_state__?.workerData;
}
