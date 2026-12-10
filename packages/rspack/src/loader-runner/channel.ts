import {
  MessageChannel,
  type MessagePort,
  receiveMessageOnPort,
} from 'node:worker_threads';

interface RpcRequestMessage<TReq> {
  type: 'request';
  id: number;
  payload: TReq;
}

interface RpcRequestSyncMessage<TSyncReq> {
  type: 'request-sync';
  id: number;
  payload: TSyncReq;
  sharedBuffer: SharedArrayBuffer;
  responsePort?: MessagePort;
}

interface RpcResponseMessage {
  type: 'response';
  id: number;
  data: any;
}

interface RpcResponseErrorMessage {
  type: 'response-error';
  id: number;
  error: WorkerError;
}

type RpcClientMessage = RpcResponseMessage | RpcResponseErrorMessage;
type RpcServerMessage<TReq, TSyncReq> =
  RpcRequestMessage<TReq> | RpcRequestSyncMessage<TSyncReq>;

type SerializedAggregateErrorMember =
  | {
      __internal__type: 'error';
      value: WorkerError;
    }
  | {
      __internal__type: 'value';
      value: unknown;
    };

export type WorkerError = Error & {
  __internal__isAggregateError?: boolean;
  errors?: unknown;
};

function serializeAggregateErrorMember(
  value: unknown,
): SerializedAggregateErrorMember {
  return value instanceof Error
    ? {
        __internal__type: 'error',
        value: serializeErrorWithoutCloneCheck(value),
      }
    : {
        __internal__type: 'value',
        value,
      };
}

function serializeErrorWithoutCloneCheck(error: unknown): WorkerError {
  if (
    error instanceof Error ||
    (error && typeof error === 'object' && 'message' in error)
  ) {
    // Consider object with message property as an error
    const serializedError = {
      ...error,
      name: (error as Error).name,
      stack: (error as Error).stack,
      message: (error as Error).message,
    } as WorkerError;
    if (error instanceof AggregateError) {
      serializedError.__internal__isAggregateError = true;
      serializedError.errors = error.errors.map(serializeAggregateErrorMember);
    } else {
      delete serializedError.__internal__isAggregateError;
    }
    return serializedError;
  }

  if (typeof error === 'string') {
    return {
      name: 'Error',
      message: error,
    };
  }

  throw new Error(
    'Failed to serialize error, only string, Error instances and objects with a message property are supported',
  );
}

export function serializeError(error: unknown): WorkerError {
  try {
    const serializedError = serializeErrorWithoutCloneCheck(error);
    structuredClone(serializedError);
    return serializedError;
  } catch (serializationError) {
    const reason =
      serializationError instanceof Error
        ? serializationError.message
        : 'unknown reason';
    return serializeErrorWithoutCloneCheck(
      new Error(`Failed to serialize error: ${reason}`),
    );
  }
}

function deserializeAggregateErrorMember(
  member: SerializedAggregateErrorMember,
): unknown {
  return member.__internal__type === 'error'
    ? deserializeError(member.value)
    : member.value;
}

export function deserializeError(error: WorkerError): WorkerError {
  const { __internal__isAggregateError, errors, ...properties } = error;
  const shouldDeserializeAsAggregate =
    __internal__isAggregateError === true && Array.isArray(errors);
  const deserializedError = (
    shouldDeserializeAsAggregate
      ? new AggregateError(
          errors.map(deserializeAggregateErrorMember),
          error.message,
        )
      : new Error(error.message)
  ) as WorkerError;
  Object.assign(deserializedError, properties);
  if (!shouldDeserializeAsAggregate && errors !== undefined) {
    deserializedError.errors = errors;
  }
  return deserializedError;
}

export interface RpcClientOptions {
  isPeerAlive?: () => boolean;
}

export class RpcClient<TReq, TSyncReq = TReq> {
  readonly #port: MessagePort;
  readonly #isPeerAlive: (() => boolean) | undefined;
  #syncPort: MessagePort | undefined;
  #nextId = 1;
  #pending = new Map<number, (err: WorkerError | null, data: any) => void>();
  #closed = false;

  constructor(port: MessagePort, options?: RpcClientOptions) {
    this.#port = port;
    this.#isPeerAlive = options?.isPeerAlive;
    port.on('message', (message: RpcClientMessage) => {
      if (message.type === 'response') {
        const callback = this.#pending.get(message.id);
        if (callback) {
          this.#pending.delete(message.id);
          callback(null, message.data);
        } else {
          throw new Error(
            `No callback found for response with id ${message.id}`,
          );
        }
      } else if (message.type === 'response-error') {
        const callback = this.#pending.get(message.id);
        if (callback) {
          this.#pending.delete(message.id);
          callback(deserializeError(message.error), undefined);
        } else {
          throw new Error(
            `No callback found for response with id ${message.id}`,
          );
        }
      }
    });
    port.once('close', () => {
      this.close();
    });
    // Register after `on('message')` because attaching a message listener refs the port.
    port.unref();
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

  request<T = any>(payload: TReq): Promise<T> {
    if (this.#closed) {
      return Promise.reject(new Error('Loader worker RPC channel closed'));
    }
    const id = this.#nextId++;
    return new Promise<T>((resolve, reject) => {
      this.#pending.set(id, (err, res) => {
        if (err) reject(err);
        else resolve(res);
      });
      try {
        this.#port.postMessage({
          type: 'request',
          id,
          payload,
        } satisfies RpcRequestMessage<TReq>);
      } catch (error) {
        this.#pending.delete(id);
        reject(error);
      }
    });
  }

  requestSync<T = any>(payload: TSyncReq): T {
    if (this.#closed || (this.#isPeerAlive && !this.#isPeerAlive())) {
      this.close();
      throw new Error(
        'Compiler thread exited while waiting for loader RPC response',
      );
    }
    const id = this.#nextId++;
    const sharedBuffer = new SharedArrayBuffer(8);
    const sharedBufferView = new Int32Array(sharedBuffer);
    const request: RpcRequestSyncMessage<TSyncReq> = {
      type: 'request-sync',
      id,
      payload,
      sharedBuffer,
    };
    if (this.#syncPort) {
      this.#port.postMessage(request);
    } else {
      const { port1, port2 } = new MessageChannel();
      port1.unref();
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

    if (this.#isPeerAlive) {
      for (;;) {
        const status = Atomics.wait(sharedBufferView, 0, 0, 10);
        if (status === 'ok' || status === 'not-equal') {
          break;
        }
        if (status === 'timed-out') {
          if (this.#closed || !this.#isPeerAlive()) {
            this.close();
            throw new Error(
              'Compiler thread exited while waiting for loader RPC response',
            );
          }
          continue;
        }
        throw new Error(`Internal error: Atomics.wait() failed: ${status}`);
      }
    } else {
      const status = Atomics.wait(sharedBufferView, 0, 0);
      if (status !== 'ok' && status !== 'not-equal') {
        throw new Error(`Internal error: Atomics.wait() failed: ${status}`);
      }
    }

    const received = receiveMessageOnPort(this.#syncPort);
    if (!received) {
      throw new Error('Loader worker sync RPC port closed before response');
    }
    const message = received.message as
      RpcResponseMessage | RpcResponseErrorMessage;
    if (id !== message.id) {
      throw new Error(`Unexpected response id: ${message.id}, expected: ${id}`);
    }
    if (message.type === 'response') {
      return message.data;
    }
    throw deserializeError(message.error);
  }
}

export interface RpcServerHandlers<TReq, TSyncReq = TReq> {
  onRequest(payload: TReq): Promise<unknown> | unknown;
  onSyncRequest(payload: TSyncReq): unknown;
  onClose?: () => void;
  onMessageError?: (error: unknown) => void;
}

export interface RpcServer {
  close(): void;
}

export function attachRpcServer<TReq, TSyncReq = TReq>(
  port: MessagePort,
  handlers: RpcServerHandlers<TReq, TSyncReq>,
): RpcServer {
  let syncPort: MessagePort | undefined;
  let closed = false;

  const cleanup = () => {
    if (closed) return;
    closed = true;
    syncPort?.close();
    syncPort = undefined;
    handlers.onClose?.();
  };

  port.once('close', cleanup);
  if (handlers.onMessageError) {
    port.on('messageerror', handlers.onMessageError);
  }

  port.on('message', (message: RpcServerMessage<TReq, TSyncReq>) => {
    if (message.type === 'request') {
      Promise.resolve()
        .then(() => handlers.onRequest(message.payload))
        .then(
          (result) => {
            try {
              port.postMessage({
                type: 'response',
                id: message.id,
                data: result,
              } satisfies RpcResponseMessage);
            } catch (postError) {
              try {
                port.postMessage({
                  type: 'response-error',
                  id: message.id,
                  error: serializeError(postError),
                } satisfies RpcResponseErrorMessage);
              } catch {}
            }
          },
          (error) => {
            try {
              port.postMessage({
                type: 'response-error',
                id: message.id,
                error: serializeError(error),
              } satisfies RpcResponseErrorMessage);
            } catch {}
          },
        );
      return;
    }

    if (message.type === 'request-sync') {
      if (message.responsePort) {
        syncPort?.close();
        syncPort = message.responsePort;
        syncPort.unref();
      }
      const responsePort = syncPort!;
      const sharedBufferView = new Int32Array(message.sharedBuffer);
      try {
        const result = handlers.onSyncRequest(message.payload);
        responsePort.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies RpcResponseMessage);
      } catch (error) {
        try {
          responsePort.postMessage({
            type: 'response-error',
            id: message.id,
            error: serializeError(error),
          } satisfies RpcResponseErrorMessage);
        } catch {}
      } finally {
        Atomics.add(sharedBufferView, 0, 1);
        Atomics.notify(sharedBufferView, 0, Number.POSITIVE_INFINITY);
      }
    }
  });
  // Register after `on('message')` because attaching a message listener refs the port.
  port.unref();

  return {
    close() {
      cleanup();
      port.close();
    },
  };
}
