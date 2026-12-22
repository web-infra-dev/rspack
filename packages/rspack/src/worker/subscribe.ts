import { type JsTask, subscribeJsTasks } from '@rspack/binding';
import { bindingHelpers } from '../util/bindingHelpers';
import type { WorkerTaskHandlers, WorkerThreadData } from './types';

export function subscribeWorkerTasks(
  ownerThreadId: number,
  handlers: WorkerTaskHandlers,
): void {
  const {
    Loader: handleLoader,
    SwcNextResolvePlan: handleSwcNextResolvePlan,
    SwcNextRunPass: handleSwcNextRunPass,
  } = handlers;
  subscribeJsTasks(
    ownerThreadId,
    (task: JsTask): Promise<unknown> => {
      try {
        switch (task.type) {
          case 'Loader':
            return Promise.resolve(handleLoader(task));
          case 'SwcNextResolvePlan':
            return Promise.resolve(handleSwcNextResolvePlan(task));
          case 'SwcNextRunPass':
            return Promise.resolve(handleSwcNextRunPass(task));
          default: {
            const unknownTask: never = task;
            return Promise.reject(
              new Error(
                `No JS task handler registered for type: ${String((unknownTask as { type?: unknown })?.type)}`,
              ),
            );
          }
        }
      } catch (error) {
        return Promise.reject(error);
      }
    },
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
