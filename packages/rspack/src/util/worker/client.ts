import {
  MessageChannel,
  type MessagePort,
  receiveMessageOnPort,
} from 'node:worker_threads';
import { deserializeError } from './error';
import type {
  WorkerError,
  WorkerMessage,
  WorkerNotificationMessage,
  WorkerRequestMessage,
  WorkerRequestSyncMessage,
  WorkerResponseErrorMessage,
  WorkerResponseMessage,
} from './types';

export type WorkerRpcMethod = (...args: any[]) => any;

export type WorkerRpcMethodMap<T> = {
  [K in keyof T]: WorkerRpcMethod;
};

export type WorkerRpcPayload<
  TMap extends WorkerRpcMethodMap<TMap>,
  K extends keyof TMap = keyof TMap,
> = {
  [P in K]: {
    requestType: P;
    data: Parameters<TMap[P]>;
  };
}[K];

export type WorkerRpcArgs<
  TMap extends WorkerRpcMethodMap<TMap>,
  K extends keyof TMap & string = keyof TMap & string,
> = {
  [P in K]: [requestType: P, ...data: Parameters<TMap[P]>];
}[K];

export class WorkerRpcClient<
  TRequests extends WorkerRpcMethodMap<TRequests> = Record<
    string,
    WorkerRpcMethod
  >,
  TSyncRequests extends WorkerRpcMethodMap<TSyncRequests> = TRequests,
  TNotifications extends WorkerRpcMethodMap<TNotifications> = Record<
    string,
    (...args: any[]) => void
  >,
> {
  readonly #port: MessagePort;
  #syncPort: MessagePort | undefined;
  #nextId = 1;
  #pending = new Map<number, (err: WorkerError | null, data: any) => void>();
  #closed = false;

  constructor(port: MessagePort) {
    this.#port = port;
    port.on('message', (workerMessage: WorkerMessage) => {
      if (workerMessage.type === 'response') {
        const { id, data } = workerMessage;
        const callback = this.#pending.get(id);
        if (callback) {
          this.#pending.delete(id);
          callback(null, data);
        } else {
          throw new Error(`No callback found for response with id ${id}`);
        }
      } else if (workerMessage.type === 'response-error') {
        const { id, error } = workerMessage;
        const callback = this.#pending.get(id);
        if (callback) {
          this.#pending.delete(id);
          callback(deserializeError(error), undefined);
        } else {
          throw new Error(`No callback found for response with id ${id}`);
        }
      } else if (workerMessage.type === 'notification-error') {
        // These methods return void. Surface failures as asynchronous rejections.
        void Promise.reject(deserializeError(workerMessage.error));
      }
    });

    port.once('close', () => {
      this.close();
    });
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    const closedError = new Error('Loader worker RPC channel closed');
    for (const callback of this.#pending.values()) {
      callback(closedError as WorkerError, undefined);
    }
    this.#pending.clear();
    this.#syncPort?.close();
    this.#syncPort = undefined;
    this.#port.close();
  }

  notify(...args: WorkerRpcArgs<TNotifications>): void {
    if (this.#closed) return;
    const [requestType, ...data] = args;
    this.#port.postMessage({
      type: 'notification',
      payload: { requestType, data },
    } satisfies WorkerNotificationMessage<WorkerRpcPayload<TNotifications>>);
  }

  send<TArgs extends WorkerRpcArgs<TRequests>>(
    ...args: TArgs
  ): Promise<Awaited<ReturnType<TRequests[TArgs[0]]>>> {
    if (this.#closed) {
      return Promise.reject(new Error('Loader worker RPC channel closed'));
    }
    const id = this.#nextId++;
    const [requestType, ...data] = args;
    this.#port.postMessage({
      type: 'request',
      id,
      payload: { requestType, data },
    } satisfies WorkerRequestMessage<WorkerRpcPayload<TRequests>>);
    return new Promise<Awaited<ReturnType<TRequests[TArgs[0]]>>>(
      (resolve, reject) => {
        this.#pending.set(id, (err, data) => {
          if (err) {
            reject(err);
            return;
          }
          resolve(data);
        });
      },
    );
  }

  sendSync<TArgs extends WorkerRpcArgs<TSyncRequests>>(
    ...args: TArgs
  ): Awaited<ReturnType<TSyncRequests[TArgs[0]]>> {
    if (this.#closed) {
      throw new Error('Loader worker RPC channel closed');
    }
    const id = this.#nextId++;

    // Create `sharedArrayBuffer` for each request.
    // This is used to synchronize between the main thread and worker thread.
    const sharedBuffer = new SharedArrayBuffer(8);
    const sharedBufferView = new Int32Array(sharedBuffer);

    const [requestType, ...data] = args;
    const request: WorkerRequestSyncMessage<WorkerRpcPayload<TSyncRequests>> = {
      type: 'request-sync',
      id,
      payload: { requestType, data },
      sharedBuffer,
    };
    if (this.#syncPort) {
      this.#port.postMessage(request);
    } else {
      const { port1, port2 } = new MessageChannel();
      request.responsePort = port2;
      try {
        this.#port.postMessage(request, [port2]);
      } catch (error) {
        port1.close();
        port2.close();
        throw error;
      }
      this.#syncPort = port1;
    }

    // Atomics.wait returns immediately with the value 'not-equal'
    // Otherwise, the thread is blocked until another thread calls Atomics.notify
    // with the same memory location or the timeout is reached.
    //
    // See: https://v8.dev/features/atomics
    const status = Atomics.wait(sharedBufferView, 0, 0);
    if (status !== 'ok' && status !== 'not-equal')
      throw new Error(`Internal error: Atomics.wait() failed: ${status}`);

    const {
      message,
    }: { message: WorkerResponseMessage | WorkerResponseErrorMessage } =
      receiveMessageOnPort(this.#syncPort)!;

    if (id !== message.id) {
      throw new Error(`Unexpected response id: ${message.id}, expected: ${id}`);
    }

    if (message.type === 'response') {
      return message.data;
    }

    throw deserializeError(message.error);
  }
}
