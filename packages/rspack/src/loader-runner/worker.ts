import fs from 'node:fs';
import {
  MessageChannel,
  postMessageToThread,
  threadId,
} from 'node:worker_threads';

import {
  isCompilerThreadAlive,
  type JsLoaderRunEffects,
  type JsLoaderRunResult,
  type JsLoaderTask,
  type Module,
  subscribeJsTasks,
} from '@rspack/binding';
import { RawSource } from 'webpack-sources';
import { commitBuildInfoToRust } from '../BuildInfo';
import type { Compiler } from '../Compiler';
import { getRawResolve } from '../config/adapterResolve';
import type { Diagnostic, LoaderContext } from '../config/adapterRuleUse';
import type { Mode } from '../config/types';
import { Logger } from '../logging/Logger';
import { Resolver } from '../Resolver';
import * as swc from '../swc';
import { bindingHelpers } from '../util/bindingHelpers';
import { cleverMerge } from '../util/cleverMerge';
import { createHash } from '../util/createHash';
import { absolutify, contextify } from '../util/identifier';
import { deserializeError, RpcClient, type WorkerError } from './channel';
import {
  BRIDGE_CONNECT_KEY,
  deserializeLoaderValue,
  RequestType,
  readAdditionalData,
  type WorkerLogEntry,
  type WorkerRpcRequest,
  writeWorkerAdditionalData,
} from './protocol';
import {
  createEmittedFileSource,
  executeLoaderChain,
  initCommonLoaderContext,
  LoaderObject,
  type LoaderObjectOptions,
  normalizeExecutionError,
} from './shared';
import { loadLoader } from './utils';

type WorkerJsFilename = Parameters<JsLoaderTask['importModule']>[2];

const compilerChannels = new Map<number, RpcClient<WorkerRpcRequest>>();
const connectingChannels = new Map<
  number,
  Promise<RpcClient<WorkerRpcRequest>>
>();

async function getCompilerChannel(
  compilerThreadId: number,
): Promise<RpcClient<WorkerRpcRequest>> {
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
    const channel = new RpcClient<WorkerRpcRequest>(port1, {
      isPeerAlive: () => isCompilerThreadAlive(compilerThreadId),
    });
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

async function executeWorkerLoaders(
  task: JsLoaderTask,
): Promise<JsLoaderRunResult> {
  let module: Module | undefined;
  try {
    const { inputs, state } = task.takeRequest();
    const {
      resource,
      hot,
      _module,
      loaderState,
      loaderChainStart,
      loaderChainEnd,
    } = inputs;
    module = _module;
    const {
      compilerId,
      compilationId,
      compilerThreadId,
      mode,
      experimentsCss,
      rootContext,
      loaderOptionsSerialized,
      outputOptions,
    } = task.context;

    const channel = await getCompilerChannel(compilerThreadId);
    const sendRequest = <T = any>(requestType: RequestType, ...data: any[]) =>
      channel.request<T>({
        compilerId,
        compilationId,
        requestType,
        data,
      });
    const sendRequestSync = <T = any>(
      requestType: RequestType,
      ...data: any[]
    ) =>
      channel.requestSync<T>({
        compilerId,
        compilationId,
        requestType,
        data,
      });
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
          ? () =>
              descriptor.optionsSerialized !== undefined
                ? (deserializeLoaderValue(
                    descriptor.optionsSerialized,
                  ) as LoaderObjectOptions)
                : undefined
          : () => undefined,
      });
    });

    const loaderOptions = loaderOptionsSerialized
      ? (deserializeLoaderValue(loaderOptionsSerialized) as Record<
          string,
          unknown
        >)
      : undefined;

    const { contextDirectory, getDependencies } = initCommonLoaderContext(
      loaderContext,
      loaderContext,
      {
        resource,
        hot,
        mode: mode as Mode,
        sourceMap: _module.useSourceMap,
        rootContext,
        loaderOptions,
        loaders,
        state,
        effects,
        getResolver(options) {
          if (!options) {
            return new Resolver(task.getResolver());
          }
          const { dependencyType, resolveToContext, ...resolve } = options;
          return new Resolver(
            task.getResolver({
              ...getRawResolve(resolve),
              dependencyType,
              resolveToContext,
            }),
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
          task.importModule(
            request,
            layer,
            publicPath as WorkerJsFilename,
            baseUri,
            originalModule,
            originalModuleContext,
            callback,
          );
        },
        async takeModuleExecutionResultAsync(id, isError) {
          const result = await sendRequest<unknown>(
            RequestType.TakeModuleExecutionResult,
            id,
            isError,
          );
          if (
            isError &&
            result &&
            typeof result === 'object' &&
            'error' in result &&
            (result as { error?: WorkerError }).error
          ) {
            return deserializeError((result as { error: WorkerError }).error);
          }
          return result;
        },
        getModuleIdentifier: () => _module.identifier(),
      },
    );

    loaderContext.parallel = true;
    loaderContext.fs = fs as unknown as LoaderContext['fs'];

    const createWorkerLogger = (name: string | (() => string)): Logger => {
      if (!name) {
        throw new TypeError(
          'Compilation.getLogger(name) called without a name',
        );
      }
      let logName = name;
      const resolveLogName = (): string => {
        if (typeof logName === 'function') {
          logName = logName();
          if (!logName) {
            throw new TypeError(
              'Compilation.getLogger(name) called with a function not returning a name',
            );
          }
        }
        return logName;
      };
      return new Logger(
        (type, args) => {
          pendingLogs.push({
            name: resolveLogName(),
            type,
            args,
          });
        },
        (childName): Logger => {
          if (
            typeof logName === 'function' ||
            typeof childName === 'function'
          ) {
            let normalizedChildName = childName;
            return createWorkerLogger(() => {
              const parentName = resolveLogName();
              if (typeof normalizedChildName === 'function') {
                normalizedChildName = normalizedChildName();
                if (!normalizedChildName) {
                  throw new TypeError(
                    'Logger.getChildLogger(name) called with a function not returning a name',
                  );
                }
              }
              return `${parentName}/${normalizedChildName}`;
            });
          }
          return createWorkerLogger(`${logName}/${childName}`);
        },
      );
    };

    loaderContext.getLogger = function getLogger(name?: string) {
      return createWorkerLogger([name, resource].filter(Boolean).join('|'));
    } as LoaderContext['getLogger'];

    loaderContext.emitFile = function emitFile(
      name,
      content,
      sourceMapArg?,
      assetInfo?,
    ) {
      const source = createEmittedFileSource(
        name,
        content,
        sourceMapArg,
        contextDirectory,
        loaderContext.sourceMap,
        _module.useSimpleSourceMap,
      );
      loaderContext._module.emitFile(
        name,
        source ?? new RawSource(content),
        assetInfo,
      );
    };

    loaderContext.experiments = {
      emitDiagnostic(diagnostic: Diagnostic) {
        pendingAsync.push(
          sendRequest(
            RequestType.EmitDiagnostic,
            diagnostic,
            _module.identifier(),
          ),
        );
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
        return createHash(type || outputOptions.hashFunction);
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

    const workerCompilation = {
      get hash(): string | null {
        return sendRequestSync<string | null>(RequestType.CompilationGetHash);
      },
      options: {
        output: {
          environment: outputOptions.environment,
        },
      },
      outputOptions: {
        hashSalt: outputOptions.hashSalt,
        hashFunction: outputOptions.hashFunction,
        hashDigest: outputOptions.hashDigest,
        hashDigestLength: outputOptions.hashDigestLength,
      },
      getPath(filename: any, data: Record<string, any> = {}) {
        if (!data.hash) {
          data = {
            hash: workerCompilation.hash ?? undefined,
            ...data,
          };
        }
        const template =
          typeof filename === 'function' ? filename(data) : filename;
        return sendRequestSync<string>(
          RequestType.CompilationGetPath,
          template,
          data,
        );
      },
      getPathWithInfo(filename: any, data: Record<string, any> = {}) {
        if (!data.hash) {
          data = {
            hash: workerCompilation.hash ?? undefined,
            ...data,
          };
        }
        const info: Record<string, any> = {};
        const template =
          typeof filename === 'function' ? filename(data, info) : filename;
        const result = sendRequestSync<{
          path: string;
          info: Record<string, any>;
        }>(
          RequestType.CompilationGetPathWithInfo,
          template,
          data,
          typeof filename === 'function' ? info : undefined,
        );
        Object.assign(info, result.info);
        return { path: result.path, info };
      },
      getAssetPath(filename: any, data: Record<string, any> = {}) {
        const template =
          typeof filename === 'function' ? filename(data) : filename;
        return sendRequestSync<string>(
          RequestType.CompilationGetAssetPath,
          template,
          data,
        );
      },
      getAssetPathWithInfo(filename: any, data: Record<string, any> = {}) {
        const info: Record<string, any> = {};
        const template =
          typeof filename === 'function' ? filename(data, info) : filename;
        const result = sendRequestSync<{
          path: string;
          info: Record<string, any>;
        }>(
          RequestType.CompilationGetAssetPathWithInfo,
          template,
          data,
          typeof filename === 'function' ? info : undefined,
        );
        Object.assign(info, result.info);
        return { path: result.path, info };
      },
    };
    loaderContext._compilation =
      workerCompilation as unknown as LoaderContext['_compilation'];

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
      writeAdditionalData: writeWorkerAdditionalData,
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
      await sendRequest(RequestType.FlushLogs, pendingLogs).catch(() => {});
    }

    const dependencies = getDependencies();
    if (dependencies) {
      state.addedDependencies = dependencies.added;
      state.removedDependencies = dependencies.removed;
    }

    return { state, effects };
  } finally {
    task.dispose(module);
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
    (task) => executeWorkerLoaders(task),
    bindingHelpers,
  );
}

// Tinypool runs a single no-op check to surface startup errors.
// Loader tasks arrive directly through the native MPMC queue.
export default function noop(): void {}
