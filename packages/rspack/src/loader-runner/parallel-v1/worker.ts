import fs from 'node:fs';
import type { MessagePort } from 'node:worker_threads';

import { JsLoaderState } from '@rspack/binding';
import type { LoaderContext } from '../../config';
import type { ResolveCallback } from '../../config/adapterRuleUse';
import type { NormalModule } from '../../NormalModule';
import { WorkerRpcClient } from '../../util/worker/client';
import { serializeError } from '../../util/worker/error';
import {
  createCodeFilterTextCache,
  invalidateCodeFilterTextCache,
  matchesCodeFilter,
} from '../codeFilter';
import { createLoaderUtils, defineLoaderRequestProperties } from '../shared';
import {
  convertArgs,
  getLoaderOptions,
  loadLoader,
  runSyncOrAsync,
} from '../utils';
import {
  createWorkerCompilation,
  createWorkerCompiler,
  createWorkerLogger,
  type WorkerCompilerOptions,
  type WorkerLogEntry,
} from '../workerShared';
import {
  type LoaderNotificationMap,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
} from './protocol';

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
  const pendingLogs: WorkerLogEntry[] = [];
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
  loaderContext.getLogger = function getLogger(name?: string) {
    return createWorkerLogger(
      [name, loaderContext.resource].filter(Boolean).join('|'),
      pendingLogs,
    );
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

  const initialCompilation = loaderContext._compilation as unknown as {
    hash: string | null;
    outputOptions: WorkerCompilerOptions['outputOptions'];
  };
  loaderContext.utils = createLoaderUtils(
    loaderContext.context,
    undefined,
    () => initialCompilation.outputOptions.hashFunction,
  );
  loaderContext._compiler = createWorkerCompiler(
    loaderContext._compiler?.options?.experiments?.css,
  ) as unknown as LoaderContext['_compiler'];
  loaderContext._compilation = createWorkerCompilation({
    getHash: () => initialCompilation.hash,
    outputOptions: initialCompilation.outputOptions,
    getPath: (template, data) =>
      sendSync(RequestType.CompilationGetPath, template, data),
    getPathWithInfo: (template, data, info) =>
      sendSync(RequestType.CompilationGetPathWithInfo, template, data, info),
    getAssetPath: (template, data) =>
      sendSync(RequestType.CompilationGetAssetPath, template, data),
    getAssetPathWithInfo: (template, data, info) =>
      sendSync(
        RequestType.CompilationGetAssetPathWithInfo,
        template,
        data,
        info,
      ),
  }) as unknown as LoaderContext['_compilation'];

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

  loaderContext.fs = fs as unknown as LoaderContext['fs'];
  defineLoaderRequestProperties(loaderContext);
  loaderContext.getOptions = () => getLoaderOptions(loaderContext);
  loaderContext.cacheable = function cacheable(flag?: boolean) {
    if (flag === false) {
      queueSideEffect(client.send(RequestType.SetCacheable, false));
    }
  };

  const shouldYieldToMainThread = (currentLoaderObject: any) =>
    !currentLoaderObject?.parallel;

  try {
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

          await loadLoader(currentLoaderObject, undefined);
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

          await loadLoader(currentLoaderObject, undefined);
          const fn = currentLoaderObject.normal;
          currentLoaderObject.normalExecuted = true;
          if (!fn) continue;
          convertArgs(args, !!currentLoaderObject.raw);
          args = (await runSyncOrAsync(fn, loaderContext, args)) || [];
          invalidateCodeFilterTextCache(codeFilterTextCache);
        }
        break;
      }
    }

    while (pendingRequests.length > 0) {
      await Promise.all(pendingRequests.splice(0));
    }

    client.notify(
      RequestType.UpdateLoaderObjects,
      loaderContext.loaderIndex,
      loaderContext.loaders.map((item) => ({
        data: item.data,
        normalExecuted: item.normalExecuted,
        pitchExecuted: item.pitchExecuted,
        filterMatched: item.filterMatched,
      })),
    );

    client.notify(RequestType.UpdateBuildInfo, buildInfo);

    return args;
  } finally {
    if (pendingLogs.length > 0) {
      client.notify(RequestType.FlushLogs, pendingLogs);
    }
  }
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
