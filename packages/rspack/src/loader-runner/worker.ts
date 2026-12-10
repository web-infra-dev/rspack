import fs from 'node:fs';
import { promisify } from 'node:util';
import {
  MessageChannel,
  type MessagePort,
  receiveMessageOnPort,
} from 'node:worker_threads';

import { JsLoaderState } from '@rspack/binding';
import type { Logger } from '../logging/Logger';
import type { NormalModule } from '../NormalModule';
import type { LoaderContext } from '../config';
import type { ResolveCallback } from '../config/adapterRuleUse';
import * as swc from '../swc';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';
import { absolutify, contextify } from '../util/identifier';
import { deserializeError, serializeError } from '../util/worker/error';
import type {
  WorkerError,
  WorkerMessage,
  WorkerNotificationMessage,
  WorkerRequestMessage,
  WorkerRequestSyncMessage,
  WorkerResponseErrorMessage,
  WorkerResponseMessage,
} from '../util/worker/types';
import {
  createCodeFilterTextCache,
  invalidateCodeFilterTextCache,
  matchesCodeFilter,
} from './codeFilter';
import loadLoader from './loadLoader';
import {
  type LoaderNotificationMap,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
} from './protocol';
import { convertArgs, getLoaderOptions, runSyncOrAsync } from './utils';

interface WorkerOptions {
  loaderContext: LoaderContext & {
    loaderChainStart: number;
    loaderChainEnd: number;
  };
  loaderState: JsLoaderState;
  args: any[];

  workerData?: {
    workerPort: MessagePort;
  };
}

const loadLoaderAsync: (
  loaderObject: any,
  loaderContext: any,
) => Promise<void> = promisify(loadLoader);

type LoaderWorkerRpcClient = WorkerRpcClient<
  LoaderRequestMap,
  LoaderSyncRequestMap,
  LoaderNotificationMap
>;

async function loaderImpl(
  { args, loaderContext, loaderState }: WorkerOptions,
  client: LoaderWorkerRpcClient,
) {
  // @ts-expect-error `loaderContext.parallel` only works with loaders in worker
  loaderContext.parallel = true;
  loaderContext.dependency = loaderContext.addDependency =
    function addDependency(file) {
      client.notify(RequestType.AddDependency, file);
    };
  loaderContext.addContextDependency = function addContextDependency(context) {
    client.notify(RequestType.AddContextDependency, context);
  };
  loaderContext.addMissingDependency = function addMissingDependency(missing) {
    client.notify(RequestType.AddMissingDependency, missing);
  };
  loaderContext.addBuildDependency = function addBuildDependency(file) {
    client.notify(RequestType.AddBuildDependency, file);
  };
  loaderContext.getDependencies = function getDependencies() {
    return client.sendSync(RequestType.GetDependencies);
  };
  loaderContext.getContextDependencies = function getContextDependencies() {
    return client.sendSync(RequestType.GetContextDependencies);
  };
  loaderContext.getMissingDependencies = function getMissingDependencies() {
    return client.sendSync(RequestType.GetMissingDependencies);
  };
  loaderContext.clearDependencies = function clearDependencies() {
    client.notify(RequestType.ClearDependencies);
  };

  loaderContext.resolve = function resolve(context, request, callback) {
    client.send(RequestType.Resolve, context, request).then(
      ([result, resolveRequest]) => {
        callback(null, result, resolveRequest);
      },
      (err) => {
        callback(err);
      },
    );
  };
  loaderContext.getResolve = function getResolve(options) {
    function resolveWithOptions(
      context: string,
      request: string,
      callback: ResolveCallback,
    ): void;
    function resolveWithOptions(
      context: string,
      request: string,
    ): Promise<string | false | undefined>;
    function resolveWithOptions(
      context: string,
      request: string,
      callback?: ResolveCallback,
    ) {
      if (!callback) {
        return new Promise<string | false | undefined>((resolve, reject) => {
          client.send(RequestType.GetResolve, options, context, request).then(
            ([result]) => {
              resolve(result);
            },
            (err) => {
              reject(err);
            },
          );
        });
      }
      client.send(RequestType.GetResolve, options, context, request).then(
        ([result, resolveRequest]) => {
          callback(null, result, resolveRequest);
        },
        (err) => {
          callback(err);
        },
      );
    }

    return resolveWithOptions;
  };
  let nextLoggerId = 0;
  loaderContext.getLogger = function getLogger(name) {
    let loggerId: number | undefined;
    const sendLog = (method: keyof Logger, args: unknown[]) => {
      client.notify(
        RequestType.GetLogger,
        (loggerId ??= nextLoggerId++),
        name,
        method,
        args,
      );
    };
    return {
      error(...args) {
        sendLog('error', args);
      },
      warn(...args) {
        sendLog('warn', args);
      },
      info(...args) {
        sendLog('info', args);
      },
      log(...args) {
        sendLog('log', args);
      },
      debug(...args) {
        sendLog('debug', args);
      },
      assert(assertion, ...args) {
        if (!assertion) {
          sendLog('error', args);
        }
      },
      trace() {
        sendLog('trace', ['Trace']);
      },
      clear() {
        sendLog('clear', []);
      },
      status(...args) {
        sendLog('status', args);
      },
      group(...args) {
        sendLog('group', args);
      },
      groupCollapsed(...args) {
        sendLog('groupCollapsed', args);
      },
      groupEnd(...args) {
        sendLog('groupEnd', args);
      },
      profile(label) {
        sendLog('profile', [label]);
      },
      profileEnd(label) {
        sendLog('profileEnd', [label]);
      },
      time(label) {
        sendLog('time', [label]);
      },
      timeEnd(label) {
        sendLog('timeEnd', [label]);
      },
      timeLog(label, ...args) {
        sendLog('timeLog', [label, ...args]);
      },
      timeAggregate(label) {
        sendLog('timeAggregate', [label]);
      },
      timeAggregateEnd(label) {
        sendLog('timeAggregateEnd', [label]);
      },
    };
  } as LoaderContext['getLogger'];

  loaderContext.emitError = function emitError(err) {
    client.notify(RequestType.EmitError, serializeError(err));
  };
  loaderContext.emitWarning = function emitWarning(warning) {
    client.notify(RequestType.EmitWarning, serializeError(warning));
  };
  loaderContext.emitFile = function emitFile(
    name,
    content,
    sourceMap,
    assetInfo,
  ) {
    client.send(RequestType.EmitFile, name, content, sourceMap, assetInfo);
  };
  loaderContext.experiments = {
    emitDiagnostic(diagnostic) {
      client.send(RequestType.EmitDiagnostic, diagnostic);
    },
  };

  let absolutifyRequest: ReturnType<typeof absolutify.bindCache> | undefined;
  let contextifyRequest: ReturnType<typeof contextify.bindCache> | undefined;

  loaderContext.utils = {
    absolutify: (context, request) => {
      absolutifyRequest ??= absolutify.bindCache(undefined);
      return absolutifyRequest(context, request);
    },
    contextify: (context, request) => {
      contextifyRequest ??= contextify.bindCache(undefined);
      return contextifyRequest(context, request);
    },
    createHash: (type) => {
      return createHash(
        type || loaderContext._compilation.outputOptions.hashFunction!,
      );
    },
  };

  loaderContext._compiler = {
    ...loaderContext._compiler,
    rspack: {
      version: WEBPACK_VERSION,
      rspackVersion: RSPACK_VERSION,
      // @ts-expect-error: some properties are missing.
      experiments: {
        swc,
      },
    },
    // @ts-expect-error: some properties are missing.
    webpack: {
      version: WEBPACK_VERSION,
      rspackVersion: RSPACK_VERSION,
      util: {
        createHash,
        cleverMerge,
      },
    },
  };

  loaderContext._compilation = {
    ...loaderContext._compilation,
    getPath(filename, data = {}) {
      if (!data.hash) {
        data = {
          hash: loaderContext._compilation.hash ?? undefined,
          ...data,
        };
      }
      const template =
        typeof filename === 'function' ? filename(data) : filename;
      return client.sendSync(RequestType.CompilationGetPath, template, data);
    },
    getPathWithInfo(filename, data = {}) {
      if (!data.hash) {
        data = {
          hash: loaderContext._compilation.hash ?? undefined,
          ...data,
        };
      }
      const info = {};
      const template =
        typeof filename === 'function' ? filename(data, info) : filename;
      const result = client.sendSync(
        RequestType.CompilationGetPathWithInfo,
        template,
        data,
        info,
      );
      Object.assign(info, result.info);
      return { path: result.path, info };
    },
    getAssetPath(filename, data = {}) {
      const template =
        typeof filename === 'function' ? filename(data) : filename;
      return client.sendSync(
        RequestType.CompilationGetAssetPath,
        template,
        data,
      );
    },
    getAssetPathWithInfo(filename, data = {}) {
      const info = {};
      const template =
        typeof filename === 'function' ? filename(data, info) : filename;
      const result = client.sendSync(
        RequestType.CompilationGetAssetPathWithInfo,
        template,
        data,
        info,
      );
      Object.assign(info, result.info);
      return { path: result.path, info };
    },
  } as LoaderContext['_compilation'];

  const _module = loaderContext._module as any;
  const buildInfo: Record<string, unknown> = { ...(_module.buildInfo ?? {}) };
  loaderContext._module = {
    type: _module.type,
    identifier() {
      return _module.identifier;
    },
    matchResource: _module.matchResource,
    request: _module.request,
    userRequest: _module.userRequest,
    rawRequest: _module.rawRequest,
    buildInfo,
  } as unknown as NormalModule;

  // @ts-expect-error
  loaderContext.importModule = function importModule(
    request,
    options,
    callback,
  ) {
    if (!callback) {
      return new Promise((resolve, reject) => {
        client.send(RequestType.ImportModule, request, options).then(
          (result) => {
            resolve(result);
          },
          (err) => {
            reject(err);
          },
        );
      });
    }
    client.send(RequestType.ImportModule, request, options).then(
      (result) => {
        callback(null, result);
      },
      (err) => {
        callback(err);
      },
    );
  };

  loaderContext.fs = fs;

  Object.defineProperty(loaderContext, 'request', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'remainingRequest', {
    enumerable: true,
    get: () => {
      if (
        loaderContext.loaderIndex >= loaderContext.loaders.length - 1 &&
        !loaderContext.resource
      )
        return '';
      return loaderContext.loaders
        .slice(loaderContext.loaderIndex + 1)
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!');
    },
  });
  Object.defineProperty(loaderContext, 'currentRequest', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .slice(loaderContext.loaderIndex)
        .map((o) => o.request)
        .concat(loaderContext.resource || '')
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'previousRequest', {
    enumerable: true,
    get: () =>
      loaderContext.loaders
        .slice(0, loaderContext.loaderIndex)
        .map((o) => o.request)
        .join('!'),
  });
  Object.defineProperty(loaderContext, 'query', {
    enumerable: true,
    get: () => {
      const entry = loaderContext.loaders[loaderContext.loaderIndex];
      return entry.options && typeof entry.options === 'object'
        ? entry.options
        : entry.ident && entry.options === undefined
          ? ''
          : entry.query;
    },
  });

  loaderContext.getOptions = () => getLoaderOptions(loaderContext);

  loaderContext.cacheable = function cacheable(flag?: boolean) {
    if (flag === false) {
      client.send(RequestType.SetCacheable, false);
    }
  };

  Object.defineProperty(loaderContext, 'data', {
    enumerable: true,
    get: () => loaderContext.loaders[loaderContext.loaderIndex].data,
    set: (value) => {
      loaderContext.loaders[loaderContext.loaderIndex].data = value;
    },
  });

  const shouldYieldToMainThread = (currentLoaderObject: any) => {
    if (!currentLoaderObject?.parallel) {
      return true;
    }
    return false;
  };

  // Execute loader list until the current loader object is to yield to the main
  // thread. This happens when the loader is marked as non-parallel. The
  // factory-prepared execution chain guarantees that this range contains only
  // JavaScript loaders.
  switch (loaderState) {
    case JsLoaderState.Pitching: {
      while (loaderContext.loaderIndex < loaderContext.loaderChainEnd) {
        const currentLoaderObject =
          loaderContext.loaders[loaderContext.loaderIndex];
        if (shouldYieldToMainThread(currentLoaderObject)) break;
        if (currentLoaderObject.pitchExecuted) {
          loaderContext.loaderIndex += 1;
          continue;
        }

        await loadLoaderAsync(currentLoaderObject, loaderContext._compiler);
        const fn = currentLoaderObject.pitch;
        currentLoaderObject.pitchExecuted = true;
        if (!fn) continue;

        args =
          (await runSyncOrAsync(fn, loaderContext, [
            loaderContext.remainingRequest,
            loaderContext.previousRequest,
            currentLoaderObject.data,
          ])) || [];

        const hasArg = args.some((value) => value !== undefined);
        if (hasArg) {
          break;
        }
      }
      break;
    }
    case JsLoaderState.Normal: {
      const codeFilterTextCache = createCodeFilterTextCache();
      while (loaderContext.loaderIndex >= loaderContext.loaderChainStart) {
        const currentLoaderObject =
          loaderContext.loaders[loaderContext.loaderIndex];

        if (currentLoaderObject.normalExecuted) {
          loaderContext.loaderIndex--;
          continue;
        }
        const codeFilter = currentLoaderObject.codeFilter;
        if (codeFilter && !currentLoaderObject.filterMatched) {
          const matched = matchesCodeFilter(
            codeFilter,
            args[0],
            codeFilterTextCache,
          );
          if (matched === false) {
            currentLoaderObject.normalExecuted = true;
            loaderContext.loaderIndex--;
            continue;
          }
          if (matched) currentLoaderObject.filterMatched = true;
        }

        if (shouldYieldToMainThread(currentLoaderObject)) break;

        await loadLoaderAsync(currentLoaderObject, loaderContext._compiler);
        const fn = currentLoaderObject.normal;
        currentLoaderObject.normalExecuted = true;
        if (!fn) continue;
        convertArgs(args, !!currentLoaderObject.raw);
        args = (await runSyncOrAsync(fn, loaderContext, args)) || [];
        invalidateCodeFilterTextCache(codeFilterTextCache);
      }
    }
  }

  client.notify(
    RequestType.UpdateLoaderObjects,
    loaderContext.loaders.map((item) => {
      return {
        data: item.data,
        normalExecuted: item.normalExecuted,
        pitchExecuted: item.pitchExecuted,
        filterMatched: item.filterMatched,
      };
    }),
  );

  client.notify(RequestType.UpdateBuildInfo, buildInfo);

  return args;
}

type WorkerRpcMethod = (...args: any[]) => any;

type WorkerRpcMethodMap<T> = {
  [K in keyof T]: WorkerRpcMethod;
};

type WorkerRpcPayload<
  TMap extends WorkerRpcMethodMap<TMap>,
  K extends keyof TMap = keyof TMap,
> = {
  [P in K]: {
    requestType: P;
    data: Parameters<TMap[P]>;
  };
}[K];

type WorkerRpcArgs<
  TMap extends WorkerRpcMethodMap<TMap>,
  K extends keyof TMap & string = keyof TMap & string,
> = {
  [P in K]: [requestType: P, ...data: Parameters<TMap[P]>];
}[K];

class WorkerRpcClient<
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

function worker(workerOptions: WorkerOptions) {
  const workerData = workerOptions.workerData!;
  delete workerOptions.workerData;

  const client: LoaderWorkerRpcClient = new WorkerRpcClient(
    workerData.workerPort,
  );
  loaderImpl(workerOptions, client)
    .then((data) => {
      client.notify('done', ...data);
    })
    .catch((err) => {
      client.notify('done-error', serializeError(err));
    });
}

export default worker;
