import { MessageChannel, receiveMessageOnPort } from 'node:worker_threads';
import { describe, expect, it } from 'rstack/test';
import {
  WorkerRpcClient,
  type WorkerRpcPayload,
} from '../../src/util/worker/client';
import { WorkerRpcServer } from '../../src/util/worker/server';
import type { WorkerRequestSyncMessage } from '../../src/util/worker/types';

interface TestRequestMap {
  add(a: number, b: number): Promise<number>;
  fail(): Promise<void>;
}

interface TestSyncRequestMap {
  double(n: number): number;
  failSync(): never;
}

interface TestNotificationMap {
  log(msg: string): void;
}

function createDeferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

describe('WorkerRpcServer', () => {
  it('handles async requests, errors, and notifications with WorkerRpcClient', async () => {
    const { port1, port2 } = new MessageChannel();
    const notifications: string[] = [];

    const server = new WorkerRpcServer<
      WorkerRpcPayload<TestRequestMap>,
      WorkerRpcPayload<TestSyncRequestMap>,
      WorkerRpcPayload<TestNotificationMap>
    >(port1, {
      onRequest(payload) {
        if (payload.requestType === 'add') {
          return payload.data[0] + payload.data[1];
        }
        throw new Error('boom');
      },
      onNotification(payload) {
        notifications.push(payload.data[0]);
      },
    });

    const client = new WorkerRpcClient<
      TestRequestMap,
      TestSyncRequestMap,
      TestNotificationMap
    >(port2);

    try {
      client.notify('log', 'hello');
      expect(await client.send('add', 2, 3)).toBe(5);
      expect(notifications).toEqual(['hello']);
      await expect(client.send('fail')).rejects.toThrow('boom');
    } finally {
      client.close();
      server.close();
    }
  });

  it('tracks activeRequests and resolves whenIdle only after in-flight requests settle', async () => {
    const { port1, port2 } = new MessageChannel();
    const started1 = createDeferred();
    const started2 = createDeferred();
    const release1 = createDeferred<number>();
    const release2 = createDeferred<number>();
    let requestCount = 0;

    const server = new WorkerRpcServer<WorkerRpcPayload<TestRequestMap>>(
      port1,
      {
        onRequest() {
          requestCount++;
          if (requestCount === 1) {
            started1.resolve();
            return release1.promise;
          }
          started2.resolve();
          return release2.promise;
        },
      },
    );
    const client = new WorkerRpcClient<TestRequestMap>(port2);

    try {
      const req1 = client.send('add', 1, 2);
      const req2 = client.send('add', 3, 4);
      void req1.catch(() => {});
      void req2.catch(() => {});
      await Promise.all([started1.promise, started2.promise]);
      expect(server.activeRequests).toBe(2);

      let idle = false;
      const idlePromise = server.whenIdle().then(() => {
        idle = true;
      });
      await Promise.resolve();
      expect(idle).toBe(false);

      release1.resolve(3);
      expect(await req1).toBe(3);
      await Promise.resolve();
      expect(server.activeRequests).toBe(1);
      expect(idle).toBe(false);

      release2.resolve(7);
      expect(await req2).toBe(7);
      await idlePromise;
      expect(idle).toBe(true);
      expect(server.activeRequests).toBe(0);
    } finally {
      client.close();
      server.close();
    }
  });

  it('handles sync requests and signals SharedArrayBuffer on success and error', async () => {
    const { port1, port2 } = new MessageChannel();
    const { port1: syncReplyRead, port2: syncReplyWrite } =
      new MessageChannel();

    const server = new WorkerRpcServer<
      never,
      WorkerRpcPayload<TestSyncRequestMap>,
      never
    >(port1, {
      onSyncRequest(payload) {
        if (payload.requestType === 'double') {
          return payload.data[0] * 2;
        }
        throw new Error('sync-boom');
      },
    });

    try {
      const sab1 = new SharedArrayBuffer(8);
      const view1 = new Int32Array(sab1);
      const wait1 = Atomics.waitAsync(view1, 0, 0, 2000);
      port2.postMessage(
        {
          type: 'request-sync',
          id: 1,
          payload: { requestType: 'double', data: [21] },
          sharedBuffer: sab1,
          responsePort: syncReplyWrite,
        } satisfies WorkerRequestSyncMessage<
          WorkerRpcPayload<TestSyncRequestMap>
        >,
        [syncReplyWrite],
      );

      expect(wait1.async ? await wait1.value : wait1.value).toBe('ok');
      expect(Atomics.load(view1, 0)).toBe(1);
      expect(receiveMessageOnPort(syncReplyRead)?.message).toEqual({
        type: 'response',
        id: 1,
        data: 42,
      });

      const sab2 = new SharedArrayBuffer(8);
      const view2 = new Int32Array(sab2);
      const wait2 = Atomics.waitAsync(view2, 0, 0, 2000);
      port2.postMessage({
        type: 'request-sync',
        id: 2,
        payload: { requestType: 'failSync', data: [] },
        sharedBuffer: sab2,
      } satisfies WorkerRequestSyncMessage<
        WorkerRpcPayload<TestSyncRequestMap>
      >);

      expect(wait2.async ? await wait2.value : wait2.value).toBe('ok');
      expect(Atomics.load(view2, 0)).toBe(1);
      expect(receiveMessageOnPort(syncReplyRead)?.message).toMatchObject({
        type: 'response-error',
        id: 2,
        error: expect.objectContaining({ message: 'sync-boom' }),
      });
    } finally {
      syncReplyRead.close();
      port2.close();
      server.close();
    }
  });

  it('invokes onClose once and marks server closed', () => {
    const { port1, port2 } = new MessageChannel();
    let closeCount = 0;
    const server = new WorkerRpcServer(port1, {
      onClose() {
        closeCount++;
      },
    });

    expect(server.isClosed).toBe(false);
    server.close();
    server.close();
    expect(server.isClosed).toBe(true);
    expect(closeCount).toBe(1);
    port2.close();
  });

  it('closes on peer port close and still settles whenIdle for in-flight requests', async () => {
    const { port1, port2 } = new MessageChannel();
    const started = createDeferred();
    const release = createDeferred<number>();
    const closed = createDeferred();
    let closeCount = 0;

    const server = new WorkerRpcServer<WorkerRpcPayload<TestRequestMap>>(
      port1,
      {
        onRequest() {
          started.resolve();
          return release.promise;
        },
        onClose() {
          closeCount++;
          closed.resolve();
        },
      },
    );
    const client = new WorkerRpcClient<TestRequestMap>(port2);

    try {
      const reqPromise = client.send('add', 1, 2);
      await started.promise;

      const idlePromise = server.whenIdle();
      client.close();

      await expect(reqPromise).rejects.toThrow('Worker RPC channel closed');
      await closed.promise;
      expect(server.isClosed).toBe(true);
      expect(closeCount).toBe(1);
      expect(server.activeRequests).toBe(1);

      release.resolve(3);
      await idlePromise;
      expect(server.activeRequests).toBe(0);
    } finally {
      client.close();
      server.close();
    }
  });

  it('posts notification-error when onNotification throws', async () => {
    const { port1, port2 } = new MessageChannel();
    const server = new WorkerRpcServer<
      never,
      never,
      WorkerRpcPayload<TestNotificationMap>
    >(port1, {
      onNotification() {
        throw new Error('notify-boom');
      },
    });

    try {
      const replyPromise = new Promise<unknown>((resolve) => {
        port2.once('message', resolve);
      });
      port2.postMessage({
        type: 'notification',
        payload: { requestType: 'log', data: ['bad'] },
      });

      await expect(replyPromise).resolves.toMatchObject({
        type: 'notification-error',
        error: expect.objectContaining({ message: 'notify-boom' }),
      });
    } finally {
      port2.close();
      server.close();
    }
  });
});
