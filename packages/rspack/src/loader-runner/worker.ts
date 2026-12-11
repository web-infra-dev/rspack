import fs from 'node:fs';
import { deserialize } from 'node:v8';
import {
  MessageChannel,
  postMessageToThread,
  threadId,
} from 'node:worker_threads';

import {
  type CompilationId,
  type JsLoaderContext,
  type JsLoaderRunEffects,
  type JsLoaderRunRequest,
  type JsLoaderRunResult,
  type RawResolveOptionsWithDependencyType,
  subscribeJsTasks,
} from '@rspack/binding';
import { commitBuildInfoToRust } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import type { Diagnostic, LoaderContext } from '../config/adapterRuleUse';
import { Logger } from '../logging/Logger';
import * as swc from '../swc';
import { bindingHelpers } from '../util/bindingHelpers';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';
import { WorkerRpcClient } from '../util/worker/client';
import { readAdditionalData, writeAdditionalData } from './parallel';
import {
  BRIDGE_CONNECT_KEY,
  type LoaderRequestMap,
  type LoaderSyncRequestMap,
  RequestType,
  type WorkerCompilerOptions,
  type WorkerLogEntry,
} from './protocol';
import {
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  LoaderResolverCache,
  normalizeExecutionError,
} from './shared';
import { loadLoader } from './utils';

type WorkerJsFilename = Parameters<JsLoaderContext['importModule']>[2];
type LoaderRpcClient = WorkerRpcClient<LoaderRequestMap, LoaderSyncRequestMap>;

const compilerChannels = new Map<number, LoaderRpcClient>();
const connectingChannels = new Map<number, Promise<LoaderRpcClient>>();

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

function resolveLoggerName(
  name: string | (() => string),
  errorMessage: string,
): string {
  const resolved = typeof name === 'function' ? name() : name;
  if (!resolved) {
    throw new TypeError(errorMessage);
  }
  return resolved;
}

function createWorkerLogger(
  name: string | (() => string),
  pendingLogs: WorkerLogEntry[],
): Logger {
  if (!name) {
    throw new TypeError('Compilation.getLogger(name) called without a name');
  }
  let cachedName: string | undefined;
  const getName = () =>
    (cachedName ??= resolveLoggerName(
      name,
      'Compilation.getLogger(name) called with a function not returning a name',
    ));
  return new Logger(
    (type, args) => {
      pendingLogs.push({ name: getName(), type, args });
    },
    (childName) =>
      createWorkerLogger(
        typeof name === 'function' || typeof childName === 'function'
          ? () =>
              `${getName()}/${resolveLoggerName(
                childName,
                'Logger.getChildLogger(name) called with a function not returning a name',
              )}`
          : `${name}/${childName}`,
        pendingLogs,
      ),
  );
}

function createWorkerCompilation(
  channel: LoaderRpcClient,
  compilationId: CompilationId,
  outputOptions: WorkerCompilerOptions['outputOptions'],
) {
  const getHash = () =>
    channel.sendSync(RequestType.CompilationGetHash, compilationId);
  const withHash = (data: Record<string, any>) =>
    data.hash ? data : { hash: getHash() ?? undefined, ...data };
  const callPathWithInfo = (
    requestType:
      | RequestType.CompilationGetPathWithInfo
      | RequestType.CompilationGetAssetPathWithInfo,
    filename: any,
    data: Record<string, any>,
  ) => {
    const info: Record<string, any> = {};
    const template =
      typeof filename === 'function' ? filename(data, info) : filename;
    const result = channel.sendSync(
      requestType,
      compilationId,
      template,
      data,
      typeof filename === 'function' ? info : undefined,
    );
    Object.assign(info, result.info);
    return { path: result.path, info };
  };

  return {
    get hash(): string | null {
      return getHash();
    },
    options: {
      output: {
        environment: outputOptions.environment,
      },
    },
    outputOptions,
    getPath(filename: any, data: Record<string, any> = {}) {
      const next = withHash(data);
      const template =
        typeof filename === 'function' ? filename(next) : filename;
      return channel.sendSync(
        RequestType.CompilationGetPath,
        compilationId,
        template,
        next,
      );
    },
    getPathWithInfo(filename: any, data: Record<string, any> = {}) {
      return callPathWithInfo(
        RequestType.CompilationGetPathWithInfo,
        filename,
        withHash(data),
      );
    },
    getAssetPath(filename: any, data: Record<string, any> = {}) {
      const template =
        typeof filename === 'function' ? filename(data) : filename;
      return channel.sendSync(
        RequestType.CompilationGetAssetPath,
        compilationId,
        template,
        data,
      );
    },
    getAssetPathWithInfo(filename: any, data: Record<string, any> = {}) {
      return callPathWithInfo(
        RequestType.CompilationGetAssetPathWithInfo,
        filename,
        data,
      );
    },
  };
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
    const { compilerId, compilationId, compilerThreadId, optionsSerialized } =
      workerContext;
    if (!optionsSerialized) {
      throw new Error('Worker compiler options are unavailable');
    }
    const { mode, experimentsCss, rootContext, loaderOptions, outputOptions } =
      deserialize(optionsSerialized) as WorkerCompilerOptions;

    const channel = await getCompilerChannel(compilerThreadId);
    const effects: JsLoaderRunEffects = {};
    const pendingLogs: WorkerLogEntry[] = [];
    const pendingAsync: Promise<unknown>[] = [];

    const loaderContext = {
      async: undefined as any,
      callback: undefined as any,
    } as LoaderContext & Record<string, unknown>;

    const loaders = inputs.loaders.map((descriptor, index) => {
      const inChain = index >= loaderChainStart && index < loaderChainEnd;
      return new LoaderObject(descriptor, state.items[index], {
        resolveIdent: inChain
          ? (ident) => {
              if (descriptor.optionsSerialized !== undefined) {
                return deserialize(
                  descriptor.optionsSerialized,
                ) as LoaderObjectOptions;
              }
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
        importModuleNative(
          request,
          layer,
          publicPath,
          baseUri,
          originalModule,
          originalModuleContext,
          callback,
        ) {
          context.importModule(
            request,
            layer,
            publicPath as WorkerJsFilename,
            baseUri,
            originalModule,
            originalModuleContext,
            callback,
          );
        },
        takeModuleExecutionResult(id, callback) {
          channel
            .send(
              RequestType.TakeModuleExecutionResult,
              compilerId,
              compilationId,
              id,
            )
            .then(
              (exports) => callback(null, exports),
              (err) => callback(err),
            );
        },
        getModuleIdentifier: () => _module.identifier(),
        getHashFunction: () => outputOptions.hashFunction!,
      },
    );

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
          compilerId,
          compilationId,
          diagnostic,
          _module.identifier(),
        );
        void promise.catch(() => {});
        pendingAsync.push(promise);
      },
    };
    loaderContext._compiler = {
      options: {
        experiments: {
          css: experimentsCss,
        },
      },
      rspack: {
        version: WEBPACK_VERSION,
        rspackVersion: RSPACK_VERSION,
        experiments: {
          swc,
        },
      },
      webpack: {
        version: WEBPACK_VERSION,
        rspackVersion: RSPACK_VERSION,
        util: {
          createHash,
          cleverMerge,
        },
      },
    } as unknown as LoaderContext['_compiler'];
    loaderContext._compilation = createWorkerCompilation(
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
      loadLoader: (loaderObject) =>
        loadLoader(loaderObject, undefined as unknown as Compiler),
      readAdditionalData,
      writeAdditionalData: (runState, value) =>
        writeAdditionalData(runState, value, 'worker'),
    });

    commitBuildInfoToRust(_module);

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
      await channel
        .send(RequestType.FlushLogs, compilerId, compilationId, pendingLogs)
        .catch(() => {});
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

const ownerThreadId = (
  process as NodeJS.Process & {
    __tinypool_state__?: { workerData?: { ownerThreadId?: number } };
  }
).__tinypool_state__?.workerData?.ownerThreadId;

if (ownerThreadId !== undefined) {
  subscribeJsTasks(
    ownerThreadId,
    (request) => executeWorkerLoaders(request),
    bindingHelpers,
  );
}

// Tinypool runs a single no-op check to surface startup errors.
// Loader tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
