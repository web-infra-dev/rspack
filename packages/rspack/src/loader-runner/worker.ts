import fs from 'node:fs';
import {
  MessageChannel,
  type MessagePort,
  postMessageToThread,
  receiveMessageOnPort,
  threadId,
} from 'node:worker_threads';

import {
  type CompilationId,
  type CompilerId,
  isCompilerThreadAlive,
  type JsLoaderRunEffects,
  type JsLoaderRunResult,
  type JsLoaderTask,
  type Module,
  subscribeJsTasks,
} from '@rspack/binding';
import { RawSource } from 'webpack-sources';
import { flushDirtyBuildInfo } from '../BuildInfo';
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
import {
  BRIDGE_CONNECT_KEY,
  deserializeError,
  deserializeLoaderValue,
  isWorkerResponseErrorMessage,
  isWorkerResponseMessage,
  RequestType,
  readAdditionalData,
  type WorkerError,
  type WorkerLogEntry,
  type WorkerMessage,
  type WorkerRequestMessage,
  type WorkerRequestSyncMessage,
  type WorkerResponseErrorMessage,
  type WorkerResponseMessage,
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

class WorkerRpcChannel {
  readonly #port: MessagePort;
  readonly #isPeerAlive: () => boolean;
  #workerSyncPort: MessagePort | undefined;
  #nextId = 1;
  #pending = new Map<number, (err: WorkerError | null, data: any) => void>();
  #closed = false;

  constructor(port: MessagePort, isPeerAlive: () => boolean = () => true) {
    this.#port = port;
    this.#isPeerAlive = isPeerAlive;
    port.on('message', (message: WorkerMessage) => {
      if (isWorkerResponseMessage(message)) {
        const callback = this.#pending.get(message.id);
        if (callback) {
          this.#pending.delete(message.id);
          callback(null, message.data);
        } else {
          throw new Error(
            `No callback found for response with id ${message.id}`,
          );
        }
      } else if (isWorkerResponseErrorMessage(message)) {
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
    this.#workerSyncPort?.close();
    this.#workerSyncPort = undefined;
    this.#port.close();
  }

  sendRequest<T = any>(
    compilerId: CompilerId,
    compilationId: CompilationId,
    requestType: RequestType,
    ...data: any[]
  ): Promise<T> {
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
          compilerId,
          compilationId,
          requestType,
          data,
        } satisfies WorkerRequestMessage);
      } catch (error) {
        this.#pending.delete(id);
        reject(error);
      }
    });
  }

  sendRequestSync<T = any>(
    compilerId: CompilerId,
    compilationId: CompilationId,
    requestType: RequestType,
    ...data: any[]
  ): T {
    if (this.#closed || !this.#isPeerAlive()) {
      this.close();
      throw new Error(
        'Compiler thread exited while waiting for loader RPC response',
      );
    }
    const id = this.#nextId++;
    const sharedBuffer = new SharedArrayBuffer(8);
    const sharedBufferView = new Int32Array(sharedBuffer);
    const request: WorkerRequestSyncMessage = {
      type: 'request-sync',
      id,
      compilerId,
      compilationId,
      requestType,
      data,
      sharedBuffer,
    };
    if (this.#workerSyncPort) {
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
      this.#workerSyncPort = port1;
    }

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

    const received = receiveMessageOnPort(this.#workerSyncPort);
    if (!received) {
      throw new Error('Loader worker sync RPC port closed before response');
    }
    const message = received.message as
      WorkerResponseMessage | WorkerResponseErrorMessage;
    if (id !== message.id) {
      throw new Error(`Unexpected response id: ${message.id}, expected: ${id}`);
    }
    if (isWorkerResponseMessage(message)) {
      return message.data;
    }
    throw deserializeError(message.error);
  }
}

let parentThreadId = 0;
let parentChannel: WorkerRpcChannel | undefined;
const compilerChannels = new Map<number, WorkerRpcChannel>();
const connectingChannels = new Map<number, Promise<WorkerRpcChannel>>();

async function getCompilerChannel(
  compilerThreadId: number,
): Promise<WorkerRpcChannel> {
  if (compilerThreadId === parentThreadId) {
    return parentChannel!;
  }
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
    const channel = new WorkerRpcChannel(port1, () =>
      isCompilerThreadAlive(compilerThreadId),
    );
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
          const result = await channel.sendRequest<unknown>(
            compilerId,
            compilationId,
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
          channel.sendRequest(
            compilerId,
            compilationId,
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
        return channel.sendRequestSync<string | null>(
          compilerId,
          compilationId,
          RequestType.CompilationGetHash,
        );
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
        return channel.sendRequestSync<string>(
          compilerId,
          compilationId,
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
        const result = channel.sendRequestSync<{
          path: string;
          info: Record<string, any>;
        }>(
          compilerId,
          compilationId,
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
        return channel.sendRequestSync<string>(
          compilerId,
          compilationId,
          RequestType.CompilationGetAssetPath,
          template,
          data,
        );
      },
      getAssetPathWithInfo(filename: any, data: Record<string, any> = {}) {
        const info: Record<string, any> = {};
        const template =
          typeof filename === 'function' ? filename(data, info) : filename;
        const result = channel.sendRequestSync<{
          path: string;
          info: Record<string, any>;
        }>(
          compilerId,
          compilationId,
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

    flushDirtyBuildInfo(_module);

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
        .sendRequest(
          compilerId,
          compilationId,
          RequestType.FlushLogs,
          pendingLogs,
        )
        .catch(() => {});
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

let initialized = false;

// Tinypool runs only this startup handshake. Loader tasks arrive through MPMC.
export default async function initialize({
  port,
  control,
  parentThreadId: parentId,
}: {
  port: MessagePort;
  control: MessagePort;
  parentThreadId: number;
}): Promise<void> {
  if (!initialized) {
    parentThreadId = parentId;
    parentChannel = new WorkerRpcChannel(port);
    subscribeJsTasks(
      parentThreadId,
      (task) => executeWorkerLoaders(task),
      bindingHelpers,
    );
    initialized = true;
  } else {
    port.close();
  }
  await new Promise<void>((resolve) => {
    control.once('message', () => {
      control.close();
      resolve();
    });
    control.postMessage({ threadId });
  });
}
