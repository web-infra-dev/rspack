import type { JsLoaderRunResult, JsTask } from '@rspack/binding';
import type { WorkerError } from '../util/worker/types';

export type WorkerThreadData = {
  ownerThreadId: number;
  poolId: string;
};

export type WorkerCallResponse =
  { ok: true; value: unknown } | { ok: false; error: WorkerError };

export type JsTaskType = JsTask['type'];

export type JsTaskByType<T extends JsTaskType> = Extract<JsTask, { type: T }>;

export interface JsTaskResultMap {
  Loader: JsLoaderRunResult;
  Call: Buffer;
}

export type JsTaskResult<T extends JsTaskType> = T extends keyof JsTaskResultMap
  ? JsTaskResultMap[T]
  : unknown;

export type JsTaskHandler<T extends JsTaskType = JsTaskType> = (
  task: JsTaskByType<T>,
) => Promise<JsTaskResult<T>>;

export type WorkerTaskHandlers = {
  [T in JsTaskType]: JsTaskHandler<T>;
};
