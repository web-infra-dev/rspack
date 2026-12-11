import fs from 'node:fs';
import { promisify } from 'node:util';
import type { MessagePort } from 'node:worker_threads';

import { JsLoaderState } from '@rspack/binding';
import type { Logger } from '../logging/Logger';
import type { NormalModule } from '../NormalModule';
import type { LoaderContext } from '../config';
import type { ResolveCallback } from '../config/adapterRuleUse';
import * as swc from '../swc';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';
import { absolutify, contextify } from '../util/identifier';
import { WorkerRpcClient } from '../util/worker/client';
import { serializeError } from '../util/worker/error';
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
  taskState: { finished: boolean },
) {
  const pendingRequests: Promise<unknown>[] = [];
  const queueSideEffect = (promise: Promise<unknown>) => {
    // Prevent unhandledRejection if the main thread rejects while the loader
    // is still awaiting other async work; the original promise is awaited in
    // Promise.all before completion.
    void promise.catch(() => {});
    pendingRequests.push(promise);
  };
  const sendSync: LoaderWorkerRpcClient['sendSync'] = (...syncArgs) => {
    if (taskState.finished) {
      throw new Error('Loader worker RPC channel closed');
    }
    return client.sendSync(...syncArgs);
  };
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
    return sendSync(RequestType.GetDependencies);
  };
  loaderContext.getContextDependencies = function getContextDependencies() {
    return sendSync(RequestType.GetContextDependencies);
  };
  loaderContext.getMissingDependencies = function getMissingDependencies() {
    return sendSync(RequestType.GetMissingDependencies);
  };
  loaderContext.clearDependencies = function clearDependencies() {
    client.notify(RequestType.ClearDependencies);
  };

  loaderContext.resolve = function resolve(context, request, callback) {
    client.send(RequestType.Resolve, context, request).then(
      ([result, resolveRequest]) => {
        if (taskState.finished) return;
        callback(null, result, resolveRequest);
      },
      (err) => {
        if (taskState.finished) return;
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
          if (taskState.finished) return;
          callback(null, result, resolveRequest);
        },
        (err) => {
          if (taskState.finished) return;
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
    queueSideEffect(
      client.send(RequestType.EmitFile, name, content, sourceMap, assetInfo),
    );
  };
  loaderContext.experiments = {
    emitDiagnostic(diagnostic) {
      queueSideEffect(client.send(RequestType.EmitDiagnostic, diagnostic));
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
      return sendSync(RequestType.CompilationGetPath, template, data);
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
      const result = sendSync(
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
      return sendSync(RequestType.CompilationGetAssetPath, template, data);
    },
    getAssetPathWithInfo(filename, data = {}) {
      const info = {};
      const template =
        typeof filename === 'function' ? filename(data, info) : filename;
      const result = sendSync(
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
        if (taskState.finished) return;
        callback(null, result);
      },
      (err) => {
        if (taskState.finished) return;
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
      queueSideEffect(client.send(RequestType.SetCacheable, false));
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

  if (pendingRequests.length > 0) {
    await Promise.all(pendingRequests);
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

function worker(workerOptions: WorkerOptions) {
  const workerData = workerOptions.workerData!;
  delete workerOptions.workerData;

  const client: LoaderWorkerRpcClient = new WorkerRpcClient(
    workerData.workerPort,
  );
  const taskState = { finished: false };
  loaderImpl(workerOptions, client, taskState)
    .then((data) => {
      taskState.finished = true;
      client.notify('done', ...data);
    })
    .catch((err) => {
      taskState.finished = true;
      client.notify('done-error', serializeError(err));
    });
}

export default worker;
