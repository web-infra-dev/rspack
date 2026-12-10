import { MessageChannel, receiveMessageOnPort } from 'node:worker_threads';
import { describe, expect, it } from 'rstack/test';
import {
  attachRpcServer,
  deserializeError,
  RpcClient,
  serializeError,
} from '../../src/loader-runner/channel';

describe('loader-runner channel', () => {
  it('round-trips async requests and structured errors', async () => {
    const { port1, port2 } = new MessageChannel();
    const server = attachRpcServer<{ op: string; value?: unknown }>(port1, {
      onRequest: async (payload) => {
        if (payload.op === 'double') {
          return (payload.value as number) * 2;
        }
        if (payload.op === 'aggregate-error') {
          const inner = Object.assign(new TypeError('inner'), { code: 'E_IN' });
          throw new AggregateError([inner, 'raw'], 'outer');
        }
        if (payload.op === 'uncloneable') {
          return () => {};
        }
        throw Object.assign(new Error('boom'), { code: 'E_BOOM' });
      },
      onSyncRequest: () => null,
    });
    const client = new RpcClient<{ op: string; value?: unknown }>(port2);

    try {
      await expect(client.request({ op: 'double', value: 21 })).resolves.toBe(
        42,
      );

      await expect(client.request({ op: 'fail' })).rejects.toMatchObject({
        message: 'boom',
        code: 'E_BOOM',
      });

      const aggregate = await client
        .request({ op: 'aggregate-error' })
        .catch((err) => err);
      expect(aggregate).toBeInstanceOf(AggregateError);
      expect(aggregate.message).toBe('outer');
      expect(aggregate.errors[0]).toBeInstanceOf(Error);
      expect(aggregate.errors[0].message).toBe('inner');
      expect(aggregate.errors[0].code).toBe('E_IN');
      expect(aggregate.errors[1]).toBe('raw');

      await expect(client.request({ op: 'uncloneable' })).rejects.toThrow();
    } finally {
      client.close();
      server.close();
    }
  });

  it('orders notifications before drain and waits for active async requests', async () => {
    const { port1, port2 } = new MessageChannel();
    const events: string[] = [];
    const server = attachRpcServer<string, string, string>(port1, {
      onRequest: async (payload) => {
        events.push(`req-start:${payload}`);
        await new Promise((resolve) => setTimeout(resolve, 15));
        events.push(`req-end:${payload}`);
        return payload;
      },
      onSyncRequest: () => null,
      onNotification: (payload) => {
        events.push(`notify:${payload}`);
      },
    });
    const client = new RpcClient<string, string, string>(port2);

    try {
      client.notify('first');
      void client.request('slow');
      client.notify('second');
      await client.drain();
      expect(events).toEqual([
        'notify:first',
        'req-start:slow',
        'notify:second',
        'req-end:slow',
      ]);
    } finally {
      client.close();
      server.close();
    }
  });

  it('handles sync server requests via responsePort and SharedArrayBuffer', async () => {
    const { port1, port2 } = new MessageChannel();
    const server = attachRpcServer<string>(port1, {
      onRequest: () => undefined,
      onSyncRequest: (payload) => {
        if (payload === 'fail') {
          throw new Error('sync boom');
        }
        return `sync:${payload}`;
      },
    });
    const syncChannel = new MessageChannel();

    try {
      const firstBuffer = new SharedArrayBuffer(8);
      const firstView = new Int32Array(firstBuffer);
      port2.postMessage(
        {
          type: 'request-sync',
          id: 1,
          payload: 'hello',
          sharedBuffer: firstBuffer,
          responsePort: syncChannel.port2,
        },
        [syncChannel.port2],
      );

      await new Promise<void>((resolve) => {
        const poll = () => {
          if (Atomics.load(firstView, 0) > 0) resolve();
          else setImmediate(poll);
        };
        poll();
      });
      expect(receiveMessageOnPort(syncChannel.port1)?.message).toEqual({
        type: 'response',
        id: 1,
        data: 'sync:hello',
      });

      const secondBuffer = new SharedArrayBuffer(8);
      const secondView = new Int32Array(secondBuffer);
      port2.postMessage({
        type: 'request-sync',
        id: 2,
        payload: 'fail',
        sharedBuffer: secondBuffer,
      });

      await new Promise<void>((resolve) => {
        const poll = () => {
          if (Atomics.load(secondView, 0) > 0) resolve();
          else setImmediate(poll);
        };
        poll();
      });
      const secondMessage = receiveMessageOnPort(syncChannel.port1)?.message;
      expect(secondMessage.type).toBe('response-error');
      expect(secondMessage.id).toBe(2);
      expect(deserializeError(secondMessage.error).message).toBe('sync boom');
    } finally {
      syncChannel.port1.close();
      port2.close();
      server.close();
    }
  });

  it('rejects pending requests on close and fails sync calls when peer is dead', async () => {
    const { port1, port2 } = new MessageChannel();
    const client = new RpcClient<string>(port1, {
      isPeerAlive: () => false,
    });

    const pending = client.request('never-replied');
    expect(() => client.requestSync('sync-call')).toThrow(
      /Compiler thread exited/,
    );
    expect(client.isClosed).toBe(true);
    await expect(pending).rejects.toThrow(/RPC channel closed/);

    port2.close();
  });

  it('falls back cleanly when serializing uncloneable error properties', () => {
    const uncloneable = Object.assign(new Error('bad'), { fn: () => {} });
    const serialized = serializeError(uncloneable);
    const deserialized = deserializeError(serialized);
    expect(deserialized).toBeInstanceOf(Error);
    expect(deserialized.message).toMatch(/Failed to serialize error/);
  });
});
