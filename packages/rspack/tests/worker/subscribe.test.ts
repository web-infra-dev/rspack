import type { JsLoaderRunResult, JsTask } from '@rspack/binding';
import { beforeEach, describe, expect, it, rs } from 'rstack/test';

type SubscribedRunner = (task: JsTask) => Promise<unknown>;

let subscribedOwnerThreadId: number | undefined;
let subscribedRunner: SubscribedRunner | undefined;
let subscribedHelpers: unknown;

rs.mock('@rspack/binding', () => ({
  subscribeJsTasks(
    ownerThreadId: number,
    runner: SubscribedRunner,
    helpers: unknown,
  ) {
    subscribedOwnerThreadId = ownerThreadId;
    subscribedRunner = runner;
    subscribedHelpers = helpers;
  },
}));

rs.mock('../../src/util/bindingHelpers', () => ({
  bindingHelpers: { mock: true },
}));

import { bindingHelpers } from '../../src/util/bindingHelpers';
import { subscribeWorkerTasks } from '../../src/worker/subscribe';

describe('subscribeWorkerTasks', () => {
  beforeEach(() => {
    subscribedOwnerThreadId = undefined;
    subscribedRunner = undefined;
    subscribedHelpers = undefined;
  });

  it('dispatches Loader tasks to the Loader handler', async () => {
    const fakeRequest = { id: 'req-1' } as unknown as Extract<
      JsTask,
      { type: 'Loader' }
    >['request'];
    const fakeResult = { ok: true } as unknown as JsLoaderRunResult;
    const received: JsTask[] = [];

    subscribeWorkerTasks(7, {
      Loader: async (task) => {
        received.push(task);
        return fakeResult;
      },
    });

    expect(subscribedOwnerThreadId).toBe(7);
    expect(subscribedHelpers).toBe(bindingHelpers);
    expect(subscribedRunner).toBeTypeOf('function');

    const task: JsTask = { type: 'Loader', request: fakeRequest };
    await expect(subscribedRunner!(task)).resolves.toBe(fakeResult);
    expect(received).toEqual([task]);
  });

  it('rejects when a handler throws synchronously', async () => {
    subscribeWorkerTasks(8, {
      Loader: () => {
        throw new Error('sync loader failure');
      },
    });

    const task = { type: 'Loader', request: {} } as unknown as JsTask;
    await expect(subscribedRunner!(task)).rejects.toThrow(
      'sync loader failure',
    );
  });

  it('rejects unknown task types', async () => {
    subscribeWorkerTasks(9, {
      Loader: async () => ({}) as JsLoaderRunResult,
    });

    const unknownTask = { type: 'UnknownTask' } as unknown as JsTask;
    await expect(subscribedRunner!(unknownTask)).rejects.toThrow(
      'No JS task handler registered for type: UnknownTask',
    );
  });
});
