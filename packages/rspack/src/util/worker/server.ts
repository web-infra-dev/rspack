import type { MessagePort } from 'node:worker_threads';
import { serializeError } from './error';
import type {
  WorkerMessage,
  WorkerNotificationErrorMessage,
  WorkerRequestMessage,
  WorkerRequestSyncMessage,
  WorkerResponseErrorMessage,
  WorkerResponseMessage,
} from './types';

function isWorkerRequestMessage<TReq>(
  message: WorkerMessage<TReq, any, any>,
): message is WorkerRequestMessage<TReq> {
  return message.type === 'request';
}

function isWorkerRequestSyncMessage<TSyncReq>(
  message: WorkerMessage<any, TSyncReq, any>,
): message is WorkerRequestSyncMessage<TSyncReq> {
  return message.type === 'request-sync';
}

export interface WorkerRpcServerHandlers<
  TReq = unknown,
  TSyncReq = TReq,
  TNotify = TReq,
> {
  onRequest?: (payload: TReq) => unknown;
  onSyncRequest?: (payload: TSyncReq) => unknown;
  onNotification?: (payload: TNotify) => void;
  onMessageError?: (error: unknown) => void;
  onClose?: () => void;
}

export class WorkerRpcServer<TReq = unknown, TSyncReq = TReq, TNotify = TReq> {
  readonly #port: MessagePort;
  readonly #handlers: WorkerRpcServerHandlers<TReq, TSyncReq, TNotify>;
  #syncPort: MessagePort | undefined;
  #activeRequests = 0;
  #idleResolvers: (() => void)[] = [];
  #closed = false;

  constructor(
    port: MessagePort,
    handlers: WorkerRpcServerHandlers<TReq, TSyncReq, TNotify>,
  ) {
    this.#port = port;
    this.#handlers = handlers;

    port.on('message', (message: WorkerMessage<TReq, TSyncReq, TNotify>) => {
      if (this.#closed) return;
      if (message.type === 'notification') {
        try {
          this.#handlers.onNotification?.(message.payload);
        } catch (error) {
          if (!this.#closed) {
            this.#port.postMessage({
              type: 'notification-error',
              error: serializeError(error),
            } satisfies WorkerNotificationErrorMessage);
          }
        }
      } else if (isWorkerRequestMessage(message)) {
        this.#handleRequest(message);
      } else if (isWorkerRequestSyncMessage(message)) {
        void this.#handleSyncRequest(message);
      }
    });

    if (handlers.onMessageError) {
      port.on('messageerror', handlers.onMessageError);
    }

    port.once('close', () => {
      this.close();
    });
  }

  get isClosed(): boolean {
    return this.#closed;
  }

  get activeRequests(): number {
    return this.#activeRequests;
  }

  whenIdle(): Promise<void> {
    if (this.#activeRequests === 0) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      this.#idleResolvers.push(resolve);
    });
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#syncPort?.close();
    this.#syncPort = undefined;
    this.#port.close();
    this.#handlers.onClose?.();
  }

  #flushIdleResolvers(): void {
    if (this.#idleResolvers.length === 0) return;
    const resolvers = this.#idleResolvers;
    this.#idleResolvers = [];
    for (const resolve of resolvers) {
      resolve();
    }
  }

  #handleRequest(message: WorkerRequestMessage<TReq>): void {
    this.#activeRequests++;
    Promise.resolve()
      .then(() => {
        if (!this.#handlers.onRequest) {
          throw new Error('No request handler registered');
        }
        return this.#handlers.onRequest(message.payload);
      })
      .then((result) => {
        if (this.#closed) return;
        this.#port.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      })
      .catch((error) => {
        if (this.#closed) return;
        this.#port.postMessage({
          type: 'response-error',
          id: message.id,
          error: serializeError(error),
        } satisfies WorkerResponseErrorMessage);
      })
      .finally(() => {
        this.#activeRequests--;
        if (this.#activeRequests === 0) {
          this.#flushIdleResolvers();
        }
      });
  }

  async #handleSyncRequest(
    message: WorkerRequestSyncMessage<TSyncReq>,
  ): Promise<void> {
    // Sync requests use the regular port to preserve ordering. The first
    // request also transfers the port used for all sync replies.
    const responsePort = (this.#syncPort ??= message.responsePort!);
    const sharedBufferView = new Int32Array(message.sharedBuffer);

    try {
      if (!this.#handlers.onSyncRequest) {
        throw new Error('No sync request handler registered');
      }
      const result = await this.#handlers.onSyncRequest(message.payload);
      if (!this.#closed) {
        responsePort.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      }
    } catch (error: unknown) {
      if (!this.#closed) {
        responsePort.postMessage({
          type: 'response-error',
          id: message.id,
          error: serializeError(error),
        } satisfies WorkerResponseErrorMessage);
      }
    } finally {
      // If `Atomics.wait` on the worker side is called after this
      // `Atomics.add` call, `Atomics.wait` will return immediately
      // without putting the worker to sleep.
      Atomics.add(sharedBufferView, 0, 1);

      // Otherwise, if `Atomics.wait` is called before this `Atomics.add` call,
      // we use `Atomics.notify` to wake up the worker instead.
      Atomics.notify(sharedBufferView, 0, Number.POSITIVE_INFINITY);
    }
  }
}
