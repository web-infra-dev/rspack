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
import type { ResolveRequest } from '../Resolver';
import * as swc from '../swc';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';
import { absolutify, contextify } from '../util/identifier';
import {
  createCodeFilterTextCache,
  invalidateCodeFilterTextCache,
  matchesCodeFilter,
} from './codeFilter';
import loadLoader from './loadLoader';
import {
  deserializeError,
  RequestType,
  serializeError,
  type WorkerClientMessage,
  type WorkerDrainMessage,
  type WorkerError,
  type WorkerNotificationMessage,
  type WorkerNotificationRequestType,
  type WorkerRequestMessage,
  type WorkerRequestSyncMessage,
  type WorkerResponseErrorMessage,
  type WorkerResponseMessage,
  type WorkerRpcNotification,
  type WorkerRpcRequest,
  type WorkerRunResult,
} from './service';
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

interface WorkerRpcClient {
  notify(payload: WorkerRpcNotification): void;
  request<T = any>(payload: WorkerRpcRequest): Promise<T>;
  requestSync<T = any>(payload: WorkerRpcRequest): T;
  drain(): Promise<void>;
  close(): void;
}

async function loaderImpl(
  { args, loaderContext, loaderState }: WorkerOptions,
  client: WorkerRpcClient,
) {
  const sendRequest = <T = any>(requestType: RequestType, ...data: any[]) =>
    client.request<T>({ requestType, data });
  const sendRequestSync = <T = any>(requestType: RequestType, ...data: any[]) =>
    client.requestSync<T>({ requestType, data });
  const notify = (
    requestType: WorkerNotificationRequestType,
    ...data: any[]
  ) => {
    client.notify({ requestType, data });
  };

  // @ts-expect-error `loaderContext.parallel` only works with loaders in worker
  loaderContext.parallel = true;
  loaderContext.dependency = loaderContext.addDependency =
    function addDependency(file) {
      notify(RequestType.AddDependency, file);
    };
  loaderContext.addContextDependency = function addContextDependency(context) {
    notify(RequestType.AddContextDependency, context);
  };
  loaderContext.addMissingDependency = function addMissingDependency(missing) {
    notify(RequestType.AddMissingDependency, missing);
  };
  loaderContext.addBuildDependency = function addBuildDependency(file) {
    notify(RequestType.AddBuildDependency, file);
  };
  loaderContext.getDependencies = function getDependencies() {
    return sendRequestSync(RequestType.GetDependencies);
  };
  loaderContext.getContextDependencies = function getContextDependencies() {
    return sendRequestSync(RequestType.GetContextDependencies);
  };
  loaderContext.getMissingDependencies = function getMissingDependencies() {
    return sendRequestSync(RequestType.GetMissingDependencies);
  };
  loaderContext.clearDependencies = function clearDependencies() {
    notify(RequestType.ClearDependencies);
  };

  loaderContext.resolve = function resolve(context, request, callback) {
    sendRequest(RequestType.Resolve, context, request).then(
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
          sendRequest<[string | false | undefined, ResolveRequest | undefined]>(
            RequestType.GetResolve,
            options,
            context,
            request,
          ).then(
            ([result]) => {
              resolve(result);
            },
            (err) => {
              reject(err);
            },
          );
        });
      }
      sendRequest(RequestType.GetResolve, options, context, request).then(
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
      notify(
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
    notify(RequestType.EmitError, serializeError(err));
  };
  loaderContext.emitWarning = function emitWarning(warning) {
    notify(RequestType.EmitWarning, serializeError(warning));
  };
  loaderContext.emitFile = function emitFile(
    name,
    content,
    sourceMap,
    assetInfo,
  ) {
    sendRequest(RequestType.EmitFile, name, content, sourceMap, assetInfo);
  };
  loaderContext.experiments = {
    emitDiagnostic(diagnostic) {
      sendRequest(RequestType.EmitDiagnostic, diagnostic);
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
      return sendRequestSync(RequestType.CompilationGetPath, template, data);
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
      const result = sendRequestSync(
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
      return sendRequestSync(
        RequestType.CompilationGetAssetPath,
        template,
        data,
      );
    },
    getAssetPathWithInfo(filename, data = {}) {
      const info = {};
      const template =
        typeof filename === 'function' ? filename(data, info) : filename;
      const result = sendRequestSync(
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
        sendRequest(RequestType.ImportModule, request, options).then(
          (result) => {
            resolve(result);
          },
          (err) => {
            reject(err);
          },
        );
      });
    }
    sendRequest(RequestType.ImportModule, request, options).then(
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
      sendRequest(RequestType.SetCacheable, false);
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

  notify(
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

  notify(RequestType.UpdateBuildInfo, buildInfo);

  return args;
}

function createWorkerRpc(workerPort: MessagePort): WorkerRpcClient {
  let nextId = 1;
  let workerSyncPort: MessagePort | undefined;
  let closed = false;
  const pending = new Map<
    number,
    (err: WorkerError | null, data: any) => void
  >();

  workerPort.on('message', (message: WorkerClientMessage) => {
    if (message.type === 'response') {
      const callback = pending.get(message.id);
      if (callback) {
        pending.delete(message.id);
        callback(null, message.data);
      } else {
        throw new Error(`No callback found for response with id ${message.id}`);
      }
    } else if (message.type === 'response-error') {
      const callback = pending.get(message.id);
      if (callback) {
        pending.delete(message.id);
        callback(deserializeError(message.error), undefined);
      } else {
        throw new Error(`No callback found for response with id ${message.id}`);
      }
    } else if (message.type === 'notification-error') {
      // These methods return void. Surface failures as asynchronous rejections.
      void Promise.reject(deserializeError(message.error));
    }
  });

  const close = () => {
    if (closed) return;
    closed = true;
    const closedError = new Error('Loader worker RPC channel closed');
    for (const callback of pending.values()) {
      callback(closedError as WorkerError, undefined);
    }
    pending.clear();
    workerSyncPort?.close();
    workerSyncPort = undefined;
    workerPort.close();
  };

  workerPort.once('close', close);

  return {
    notify(payload) {
      if (closed) return;
      workerPort.postMessage({
        type: 'notification',
        payload,
      } satisfies WorkerNotificationMessage);
    },
    request<T = any>(payload: WorkerRpcRequest): Promise<T> {
      if (closed) {
        return Promise.reject(new Error('Loader worker RPC channel closed'));
      }
      const id = nextId++;
      return new Promise<T>((resolve, reject) => {
        pending.set(id, (err, data) => {
          if (err) {
            reject(err);
            return;
          }
          resolve(data);
        });
        try {
          workerPort.postMessage({
            type: 'request',
            id,
            payload,
          } satisfies WorkerRequestMessage);
        } catch (error) {
          pending.delete(id);
          reject(error);
        }
      });
    },
    drain(): Promise<void> {
      if (closed) {
        return Promise.resolve();
      }
      const id = nextId++;
      return new Promise<void>((resolve, reject) => {
        pending.set(id, (err) => {
          if (err) {
            reject(err);
            return;
          }
          resolve();
        });
        try {
          workerPort.postMessage({
            type: 'drain',
            id,
          } satisfies WorkerDrainMessage);
        } catch (error) {
          pending.delete(id);
          reject(error);
        }
      });
    },
    requestSync<T = any>(payload: WorkerRpcRequest): T {
      const id = nextId++;

      // Create `sharedArrayBuffer` for each request.
      // This is used to synchronize between the main thread and worker thread.
      const sharedBuffer = new SharedArrayBuffer(8);
      const sharedBufferView = new Int32Array(sharedBuffer);

      const request: WorkerRequestSyncMessage = {
        type: 'request-sync',
        id,
        payload,
        sharedBuffer,
      };
      if (workerSyncPort) {
        workerPort.postMessage(request);
      } else {
        const { port1, port2 } = new MessageChannel();
        request.responsePort = port2;
        try {
          workerPort.postMessage(request, [port2]);
        } catch (error) {
          port1.close();
          port2.close();
          throw error;
        }
        workerSyncPort = port1;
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
        receiveMessageOnPort(workerSyncPort)!;

      if (id !== message.id) {
        throw new Error(
          `Unexpected response id: ${message.id}, expected: ${id}`,
        );
      }

      if (message.type === 'response') {
        return message.data;
      }

      throw deserializeError(message.error);
    },
    close,
  };
}

async function worker(workerOptions: WorkerOptions): Promise<WorkerRunResult> {
  const workerData = workerOptions.workerData!;
  delete workerOptions.workerData;

  const client = createWorkerRpc(workerData.workerPort);
  try {
    const data = await loaderImpl(workerOptions, client);
    await client.drain();
    return { ok: true, data };
  } catch (err) {
    await client.drain().catch(() => {});
    return {
      ok: false,
      error: serializeError(err),
    };
  } finally {
    client.close();
  }
}

export default worker;
