import fs from 'node:fs';
import { deserialize } from 'node:v8';
import {
  MessageChannel,
  postMessageToThread,
  threadId,
} from 'node:worker_threads';

import {
  type CompilationId,
  type CompilerId,
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  type RawResolveOptionsWithDependencyType,
  subscribeJsTasks,
} from '@rspack/binding';
import '../../BuildInfo';
import type { Diagnostic, LoaderContext } from '../../config/adapterRuleUse';
import { bindingHelpers } from '../../util/bindingHelpers';
import {
  COMMIT_CUSTOM_FIELDS_SYMBOL,
  MODULE_BUILD_INFO_SYMBOL,
} from '../../util/symbols';
import { WorkerRpcClient } from '../../util/worker/client';
import { readAdditionalData, writeAdditionalData } from '../parallel';
import {
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  LoaderResolverCache,
  normalizeExecutionError,
} from '../shared';
import { loadLoader } from '../utils';
import {
  createWorkerCompilation,
  createWorkerCompiler,
  createWorkerLogger,
  type WorkerCompilerOptions,
  type WorkerLogEntry,
} from '../workerShared';
import {
  BRIDGE_CONNECT_KEY,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
} from './protocol';

type LoaderRpcClient = WorkerRpcClient<LoaderRequestMap, LoaderSyncRequestMap>;

const MAX_CACHED_COMPILERS = 64;

interface CachedLoaderOptions {
  serialized: Buffer;
  options: LoaderObjectOptions;
}

interface WorkerCompilerCache {
  compilerOptions: WorkerCompilerOptions;
  loaderOptions: Map<string, CachedLoaderOptions>;
}

const compilerChannels = new Map<number, LoaderRpcClient>();
const connectingChannels = new Map<number, Promise<LoaderRpcClient>>();
const compilerCaches = new Map<CompilerId, WorkerCompilerCache>();

function getWorkerCompilerCache(
  compilerId: CompilerId,
  context: JsLoaderRunRequest['context'],
): WorkerCompilerCache {
  const cached = compilerCaches.get(compilerId);
  if (cached) {
    compilerCaches.delete(compilerId);
    compilerCaches.set(compilerId, cached);
    return cached;
  }
  const optionsSerialized = context.getCompilerOptionsSerialized();
  if (!optionsSerialized) {
    throw new Error('Worker compiler options are unavailable');
  }
  const entry: WorkerCompilerCache = {
    compilerOptions: deserialize(optionsSerialized) as WorkerCompilerOptions,
    loaderOptions: new Map(),
  };
  if (compilerCaches.size >= MAX_CACHED_COMPILERS) {
    const oldestKey = compilerCaches.keys().next().value;
    if (oldestKey !== undefined) {
      compilerCaches.delete(oldestKey);
    }
  }
  compilerCaches.set(compilerId, entry);
  return entry;
}

async function getCompilerChannel(
  compilerThreadId: number,
): Promise<LoaderRpcClient> {
  const cached = compilerChannels.get(compilerThreadId);
  if (cached && !cached.isClosed) {
    return cached;
  }
  const connecting = connectingChannels.get(compilerThreadId);
  if (connecting) {
    return connecting;
  }

  const connect = (async () => {
    const { port1, port2 } = new MessageChannel();
    const channel: LoaderRpcClient = new WorkerRpcClient<
      LoaderRequestMap,
      LoaderSyncRequestMap
    >(port1);
    port1.once('close', () => {
      if (compilerChannels.get(compilerThreadId) === channel) {
        compilerChannels.delete(compilerThreadId);
      }
    });
    try {
      await postMessageToThread(
        compilerThreadId,
        {
          [BRIDGE_CONNECT_KEY]: true,
          poolId,
          workerThreadId: threadId,
          port: port2,
        },
        [port2],
      );
      compilerChannels.set(compilerThreadId, channel);
      return channel;
    } catch (error) {
      channel.close();
      throw error;
    } finally {
      connectingChannels.delete(compilerThreadId);
    }
  })();
  connectingChannels.set(compilerThreadId, connect);
  return connect;
}

function createNativeWorkerCompilation(
  channel: LoaderRpcClient,
  compilationId: CompilationId,
  outputOptions: WorkerCompilerOptions['outputOptions'],
) {
  return createWorkerCompilation({
    getHash: () =>
      channel.sendSync(RequestType.CompilationGetHash, compilationId),
    outputOptions,
    getPath: (template, data) =>
      channel.sendSync(
        RequestType.CompilationGetPath,
        compilationId,
        template,
        data,
      ),
    getPathWithInfo: (template, data, info) =>
      channel.sendSync(
        RequestType.CompilationGetPathWithInfo,
        compilationId,
        template,
        data,
        info,
      ),
    getAssetPath: (template, data) =>
      channel.sendSync(
        RequestType.CompilationGetAssetPath,
        compilationId,
        template,
        data,
      ),
    getAssetPathWithInfo: (template, data, info) =>
      channel.sendSync(
        RequestType.CompilationGetAssetPathWithInfo,
        compilationId,
        template,
        data,
        info,
      ),
  });
}

async function executeWorkerLoaders({
  inputs,
  state,
  context,
}: JsLoaderRunRequest): Promise<JsLoaderRunResult> {
  const {
    resource,
    hot,
    _module,
    loaderState,
    loaderChainStart,
    loaderChainEnd,
  } = inputs;
  try {
    const workerContext = context.workerContext;
    if (!workerContext) {
      throw new Error('Worker loader context is unavailable');
    }
    const { compilerId, compilationId, compilerThreadId } = workerContext;
    const compilerCache = getWorkerCompilerCache(compilerId, context);
    const { mode, experimentsCss, rootContext, loaderOptions, outputOptions } =
      compilerCache.compilerOptions;

    const channel = await getCompilerChannel(compilerThreadId);
    const effects: JsLoaderRunEffects = {};
    const pendingLogs: WorkerLogEntry[] = [];
    const pendingAsync: Promise<unknown>[] = [];

    const loaderContext = {} as LoaderContext;

    const loaders = inputs.loaders.map((descriptor, index) => {
      const inChain = index >= loaderChainStart && index < loaderChainEnd;
      return new LoaderObject(descriptor, state.items[index], {
        resolveIdent: inChain
          ? (ident) => {
              const serialized = context.getLoaderOptionsSerialized(index);
              if (serialized !== null) {
                const cached = compilerCache.loaderOptions.get(ident);
                if (cached && cached.serialized.equals(serialized)) {
                  return cached.options;
                }
                const options = deserialize(serialized) as LoaderObjectOptions;
                compilerCache.loaderOptions.set(ident, { serialized, options });
                return options;
              }
              compilerCache.loaderOptions.delete(ident);
              return channel.sendSync(
                RequestType.GetLoaderOptionsError,
                compilerId,
                ident,
                descriptor.loader,
              );
            }
          : () => undefined,
      });
    });

    let resolverCache: LoaderResolverCache | undefined;
    const getNativeResolver = (options?: RawResolveOptionsWithDependencyType) =>
      context.getResolver(options);

    const { getDependencies } = initCommonLoaderContext(
      loaderContext,
      loaderContext,
      {
        resource,
        hot,
        mode,
        sourceMap: _module.useSourceMap,
        rootContext,
        loaderOptions,
        loaders,
        state,
        effects,
        getResolver(options) {
          return (resolverCache ??= new LoaderResolverCache()).get(
            getNativeResolver,
            options,
          );
        },
        importModuleNative: (...args) => context.importModule(...args),
        takeModuleExecutionResult(id, callback) {
          channel
            .send(RequestType.TakeModuleExecutionResult, compilerId, id)
            .then(
              (exports) => callback(null, exports),
              (err) => callback(err),
            );
        },
        getModuleIdentifier: () => _module.identifier(),
        getHashFunction: () => outputOptions.hashFunction!,
      },
    );

    // @ts-expect-error `loaderContext.parallel` only works with loaders in worker
    loaderContext.parallel = true;
    loaderContext.fs = fs as unknown as LoaderContext['fs'];
    loaderContext.getLogger = function getLogger(name?: string) {
      return createWorkerLogger(
        [name, resource].filter(Boolean).join('|'),
        pendingLogs,
      );
    } as LoaderContext['getLogger'];
    loaderContext.experiments = {
      emitDiagnostic(diagnostic: Diagnostic) {
        const promise = channel.send(
          RequestType.EmitDiagnostic,
          compilationId,
          diagnostic,
          _module.identifier(),
        );
        void promise.catch(() => {});
        pendingAsync.push(promise);
      },
    };
    loaderContext._compiler = createWorkerCompiler(
      experimentsCss,
    ) as unknown as LoaderContext['_compiler'];
    loaderContext._compilation = createNativeWorkerCompilation(
      channel,
      compilationId,
      outputOptions,
    ) as unknown as LoaderContext['_compilation'];
    loaderContext._module = _module;

    getDependencies()?.mergeChanges();

    await executeLoaderChain({
      target: loaderContext,
      receiver: loaderContext,
      state,
      effects,
      loaderState,
      loaderChainStart,
      loaderChainEnd,
      getDependencies,
      loadLoader: (loaderObject) => loadLoader(loaderObject, undefined),
      readAdditionalData,
      writeAdditionalData: (runState, value) =>
        writeAdditionalData(runState, value, 'worker'),
    });

    if (Object.hasOwn(_module, MODULE_BUILD_INFO_SYMBOL)) {
      try {
        _module.buildInfo[COMMIT_CUSTOM_FIELDS_SYMBOL](true);
      } catch (error) {
        if (!effects.error) {
          effects.error = normalizeExecutionError(error);
        }
      }
    }

    if (pendingAsync.length > 0) {
      const settled = await Promise.allSettled(pendingAsync);
      if (!effects.error) {
        const rejected = settled.find(
          (result): result is PromiseRejectedResult =>
            result.status === 'rejected',
        );
        if (rejected) {
          effects.error = normalizeExecutionError(rejected.reason);
        }
      }
    }

    if (pendingLogs.length > 0) {
      try {
        await channel.send(RequestType.FlushLogs, compilationId, pendingLogs);
      } catch (err) {
        console.warn('Failed to flush parallel loader logs:', err);
      }
    }

    const dependencies = getDependencies();
    if (dependencies) {
      state.addedDependencies = dependencies.added;
      state.removedDependencies = dependencies.removed;
    }

    return { state, effects };
  } finally {
    context.dispose(_module);
  }
}

const workerData = (
  process as NodeJS.Process & {
    __tinypool_state__?: {
      workerData?: { ownerThreadId?: number; poolId?: string };
    };
  }
).__tinypool_state__?.workerData;
const ownerThreadId = workerData?.ownerThreadId;
const poolId = workerData?.poolId;

if (ownerThreadId !== undefined) {
  subscribeJsTasks(
    ownerThreadId,
    (task) => {
      switch (task.type) {
        case 'Loader':
          return executeWorkerLoaders(task.request);
        default:
          return Promise.reject(
            new Error(
              `Unsupported JS task type: ${(task as { type: string }).type}`,
            ),
          );
      }
    },
    bindingHelpers,
  );
}

// Tinypool runs a single no-op check to surface startup errors.
// Loader tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
