import { createRequire } from 'node:module';
import path from 'node:path';
import type { MessagePort } from 'node:worker_threads';
import {
  closeJsTaskPool,
  formatDiagnostic,
  registerSharedJsTaskPool,
  resolveJsTaskPoolOwner,
  type CompilationId,
  type CompilerId,
} from '@rspack/binding';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { pickCustomBuildInfoFields } from '../BuildInfo';
import { type Compilation, getCompilationById } from '../Compilation';
import { type Compiler, getCompilerById } from '../Compiler';
import type { Diagnostic } from '../config/adapterRuleUse';
import { LOG_SYMBOL } from '../logging/Logger';
import {
  BRIDGE_CONNECT_KEY,
  checkCloneableProps,
  isWorkerRequestMessage,
  isWorkerRequestSyncMessage,
  RequestType,
  readAdditionalData,
  SHARED_POOL_MESSAGE_KEY,
  serializeCompilerLoaderOptionsForParallel,
  serializeError,
  type WorkerLogEntry,
  type WorkerMessage,
  type WorkerResponseErrorMessage,
  type WorkerResponseMessage,
  serializeLoaderOptionsForParallel,
  writeMainAdditionalData,
} from './protocol';

export {
  readAdditionalData,
  serializeCompilerLoaderOptionsForParallel,
  serializeLoaderOptionsForParallel,
  writeMainAdditionalData,
};

const require = createRequire(import.meta.url);

let maxWorkers: number | undefined;
let deprecatedMaxWorkers: number | undefined;

export function setMaxWorkers(
  value: number | undefined,
  deprecated = false,
): void {
  const normalized =
    value === undefined ? undefined : Math.max(Math.trunc(value), 1);
  if (deprecated) {
    deprecatedMaxWorkers = normalized;
    return;
  }
  maxWorkers = normalized;
}

export function getMaxWorkers(): number | undefined {
  return maxWorkers ?? deprecatedMaxWorkers;
}

export function getCompilerThreadId(): number {
  if (IS_BROWSER || process.env.WASM) return 0;
  const { threadId } =
    require('node:worker_threads') as typeof import('node:worker_threads');
  return threadId;
}

const owner = getCompilerThreadId();
const parallelCompilers = new WeakSet<Compiler>();
const unserializableCompilerLoaderWarnings = new WeakMap<
  Compiler,
  { keys: string[]; error?: string }
>();
const workerPorts = new Map<number, MessagePort>();

type WorkerOptions = { maxWorkers?: number };
type SharedPoolMessage =
  | {
      [SHARED_POOL_MESSAGE_KEY]: true;
      type: 'ensure';
      options?: WorkerOptions;
    }
  | {
      [SHARED_POOL_MESSAGE_KEY]: true;
      type: 'start';
      options?: WorkerOptions;
      replyPort: MessagePort;
    };
type BridgeConnectMessage = {
  [BRIDGE_CONNECT_KEY]: true;
  workerThreadId: number;
  port: MessagePort;
};

let pool: Tinypool | undefined;
let initialization: Promise<void> | undefined;
let workerPoolFailed = false;
let compilerBridgeHostInitialized = false;
let poolOwner: number | undefined;
let sharedWorkerOptions: WorkerOptions | undefined;

const initializedWorkers = new Set<number>();

function requireCompiler(compilerId: CompilerId): Compiler {
  const compiler = getCompilerById(compilerId);
  if (!compiler) {
    throw new Error(`Compiler ${compilerId} is no longer available`);
  }
  return compiler;
}

function requireCompilation(compilationId: CompilationId): Compilation {
  const compilation = getCompilationById(compilationId);
  if (!compilation) {
    throw new Error(`Compilation ${compilationId} is no longer available`);
  }
  return compilation;
}

function attachWorkerRequestPort(
  port: MessagePort,
  workerThreadId: number,
): void {
  const previous = workerPorts.get(workerThreadId);
  if (previous && previous !== port) {
    previous.close();
  }
  workerPorts.set(workerThreadId, port);

  let mainSyncPort: MessagePort | undefined;

  port.once('close', () => {
    if (workerPorts.get(workerThreadId) === port) {
      workerPorts.delete(workerThreadId);
    }
    mainSyncPort?.close();
    mainSyncPort = undefined;
  });

  function handleAsyncRequest(
    requestType: RequestType,
    compilerId: CompilerId,
    compilationId: CompilationId,
    args: any[],
  ): Promise<unknown> | unknown {
    switch (requestType) {
      case RequestType.EmitDiagnostic: {
        const [diagnostic, moduleIdentifier] = args as [Diagnostic, string];
        const compilation = requireCompilation(compilationId);
        const formatted = Object.assign({}, diagnostic, {
          message:
            diagnostic.severity === 'warning'
              ? `ModuleWarning: ${diagnostic.message}`
              : `ModuleError: ${diagnostic.message}`,
          moduleIdentifier,
        });
        compilation.__internal__pushDiagnostic(formatDiagnostic(formatted));
        return undefined;
      }
      case RequestType.TakeModuleExecutionResult: {
        const [id, isError] = args as [number, boolean];
        const value =
          requireCompiler(compilerId).__internal__takeModuleExecutionResult(id);
        if (isError) {
          return value != null ? { error: serializeError(value) } : undefined;
        }
        return value;
      }
      case RequestType.FlushLogs: {
        const [logs] = args as [WorkerLogEntry[]];
        const compilation = requireCompilation(compilationId);
        let lastName: string | undefined;
        let lastLogger: ReturnType<Compilation['getLogger']> | undefined;
        for (const { name, type, args: logArgs } of logs) {
          if (name !== lastName) {
            lastName = name;
            lastLogger = compilation.getLogger(name);
          }
          lastLogger![LOG_SYMBOL](type, logArgs);
        }
        return undefined;
      }
      default:
        throw new Error(`Unknown async request type: ${requestType}`);
    }
  }

  function handleSyncRequest(
    requestType: RequestType,
    compilationId: CompilationId,
    args: any[],
  ): unknown {
    switch (requestType) {
      case RequestType.CompilationGetHash: {
        return requireCompilation(compilationId).hash;
      }
      case RequestType.CompilationGetPath: {
        const [filename, data] = args;
        return requireCompilation(compilationId).getPath(filename, data);
      }
      case RequestType.CompilationGetPathWithInfo: {
        const [filename, data, initialInfo] = args;
        return requireCompilation(compilationId).getPathWithInfo(
          initialInfo
            ? (_pathData, info) => {
                Object.assign(info!, initialInfo);
                return filename;
              }
            : filename,
          data,
        );
      }
      case RequestType.CompilationGetAssetPath: {
        const [filename, data] = args;
        return requireCompilation(compilationId).getAssetPath(filename, data);
      }
      case RequestType.CompilationGetAssetPathWithInfo: {
        const [filename, data, initialInfo] = args;
        return requireCompilation(compilationId).getAssetPathWithInfo(
          initialInfo
            ? (_pathData, info) => {
                Object.assign(info!, initialInfo);
                return filename;
              }
            : filename,
          data,
        );
      }
      default:
        throw new Error(`Unknown sync request type: ${requestType}`);
    }
  }

  port.on('message', (message: WorkerMessage) => {
    if (isWorkerRequestMessage(message)) {
      Promise.resolve()
        .then(() =>
          handleAsyncRequest(
            message.requestType,
            message.compilerId,
            message.compilationId,
            message.data,
          ),
        )
        .then(
          (result) => {
            try {
              port.postMessage({
                type: 'response',
                id: message.id,
                data: result,
              } satisfies WorkerResponseMessage);
            } catch (postError) {
              try {
                port.postMessage({
                  type: 'response-error',
                  id: message.id,
                  error: serializeError(postError),
                } satisfies WorkerResponseErrorMessage);
              } catch {}
            }
          },
          (error) => {
            try {
              port.postMessage({
                type: 'response-error',
                id: message.id,
                error: serializeError(error),
              } satisfies WorkerResponseErrorMessage);
            } catch {}
          },
        );
      return;
    }

    if (isWorkerRequestSyncMessage(message)) {
      if (message.responsePort) {
        mainSyncPort?.close();
        mainSyncPort = message.responsePort;
        mainSyncPort.unref();
      }
      const responsePort = mainSyncPort!;
      const sharedBufferView = new Int32Array(message.sharedBuffer);
      try {
        const result = handleSyncRequest(
          message.requestType,
          message.compilationId,
          message.data,
        );
        responsePort.postMessage({
          type: 'response',
          id: message.id,
          data: result,
        } satisfies WorkerResponseMessage);
      } catch (error) {
        try {
          responsePort.postMessage({
            type: 'response-error',
            id: message.id,
            error: serializeError(error),
          } satisfies WorkerResponseErrorMessage);
        } catch {}
      } finally {
        Atomics.add(sharedBufferView, 0, 1);
        Atomics.notify(sharedBufferView, 0, Number.POSITIVE_INFINITY);
      }
    }
  });
  // Register after `on('message')` because attaching a message listener refs the port.
  port.unref();
}

function initializeLoaderWorker(workerPool: Tinypool) {
  const { MessageChannel } =
    require('node:worker_threads') as typeof import('node:worker_threads');
  const { port1, port2 } = new MessageChannel();
  const { port1: control, port2: workerControl } = new MessageChannel();
  let resolveReady: () => void;
  let rejectReady: (error: Error) => void;
  let reused = false;
  const ready = new Promise<void>((resolve, reject) => {
    resolveReady = resolve;
    rejectReady = reject;
  });
  control.once('message', (message: { threadId?: number }) => {
    const id = message.threadId!;
    reused = initializedWorkers.has(id);
    if (reused) {
      port1.close();
    } else {
      const worker = workerPool.threads.find((item) => item.threadId === id)!;
      initializedWorkers.add(id);
      attachWorkerRequestPort(port1, id);
      worker.once('exit', (code) => {
        initializedWorkers.delete(id);
        // Tinypool replaces the thread. Initialize the replacement while the pool is active.
        if (!workerPoolFailed) {
          // process.exit() does not emit Node's error event. Notify Tinypool
          // if it has not already removed this thread after an error.
          if (workerPool.threads.includes(worker)) {
            worker.emit('error', new Error(`Loader worker exited (${code})`));
          }
          queueWorkerInitialization();
        }
        workerPorts.get(id)?.close();
        workerPorts.delete(id);
        control.close();
      });
    }
    resolveReady();
  });
  const completed = workerPool
    .run(
      { port: port2, control: workerControl, parentThreadId: owner },
      { transferList: [port2, workerControl] },
    )
    .catch((error: Error) => {
      rejectReady(error);
      throw error;
    })
    .finally(() => {
      control.close();
    });
  void completed.catch(() => {});
  return {
    ready,
    completed,
    release() {
      control.postMessage({ type: 'initialized' });
    },
    close() {
      control.close();
      port1.close();
    },
  };
}

async function initializeLoaderWorkers(): Promise<void> {
  const workers = Array.from({ length: pool!.options.minThreads }, () =>
    initializeLoaderWorker(pool!),
  );
  try {
    // Hold every startup task until all threads have checked in. Otherwise
    // Tinypool could initialize the same idle thread more than once.
    await Promise.all(workers.map((worker) => worker.ready));
    for (const worker of workers) worker.release();
    await Promise.all(workers.map((worker) => worker.completed));
  } catch (error) {
    for (const worker of workers) worker.close();
    throw error;
  }
}

function queueWorkerInitialization(): void {
  initialization = Promise.resolve(initialization)
    .then(async () => {
      await initializeLoaderWorkers();
    })
    .catch(async (error) => {
      workerPoolFailed = true;
      closeJsTaskPool(owner);
      await pool?.destroy();
      throw error;
    });
  void initialization.catch(() => {});
}

function getWorkerExecArgv(): string[] | undefined {
  if (
    !process.execArgv.some((arg) => {
      const flag = arg.split('=', 1)[0];
      return (
        flag === '--input-type' ||
        flag === '--eval' ||
        flag === '-e' ||
        flag === '--print' ||
        flag === '-p'
      );
    })
  ) {
    return undefined;
  }
  return process.execArgv.filter((arg, index, argv) => {
    const flag = arg.split('=', 1)[0];
    const prev = argv[index - 1];
    if (
      flag === '--conditions' ||
      flag === '-C' ||
      flag === '--import' ||
      flag === '--loader' ||
      flag === '--experimental-loader' ||
      flag === '--require' ||
      flag === '-r' ||
      flag === '--no-warnings'
    ) {
      return true;
    }
    return (
      prev === '--conditions' ||
      prev === '-C' ||
      prev === '--import' ||
      prev === '--loader' ||
      prev === '--experimental-loader' ||
      prev === '--require' ||
      prev === '-r'
    );
  });
}

function ensureNativeLoaderWorkersLocal(options?: WorkerOptions): void {
  if (initialization) return;
  initialization = import('tinypool').then(({ Tinypool }) => {
    const configuredMaxWorkers = getMaxWorkers() ?? options?.maxWorkers;
    const maxWorkersFromEnv = parseInt(
      process.env.RSPACK_LOADER_WORKER_THREADS || '',
      10,
    );
    const count =
      configuredMaxWorkers ||
      (maxWorkersFromEnv > 0 ? maxWorkersFromEnv : undefined) ||
      Math.max(1, require('node:os').cpus().length - 1);
    pool = new Tinypool({
      filename: path.resolve(import.meta.dirname, 'worker.js'),
      minThreads: count,
      maxThreads: count,
      concurrentTasksPerWorker: 1,
      useAtomics: false,
      execArgv: getWorkerExecArgv(),
    });
    // Idle-thread failures are reported here; exit performs native cleanup and
    // starts a handshake for the replacement thread managed by Tinypool.
    pool.on('error', () => {});
  });
  queueWorkerInitialization();
}

function supportsCrossThreadMessaging(): boolean {
  if (IS_BROWSER || process.env.WASM) return false;
  const workerThreads =
    require('node:worker_threads') as typeof import('node:worker_threads');
  return typeof workerThreads.postMessageToThread === 'function';
}

function initMainLoaderPoolHost(): void {
  if (IS_BROWSER || process.env.WASM) return;
  const workerThreads =
    require('node:worker_threads') as typeof import('node:worker_threads');
  if (
    !workerThreads.isMainThread ||
    typeof workerThreads.postMessageToThread !== 'function'
  ) {
    return;
  }
  const hadFallback = registerSharedJsTaskPool();
  if (hadFallback) {
    console.warn(
      '[Rspack] @rspack/core was loaded on the main thread after a worker thread already initialized a local parallel loader pool. Load @rspack/core on the main thread before starting worker threads to share a single loader worker pool and avoid duplicate thread pool overhead.',
    );
  }
  process.on('workerMessage', (value: unknown) => {
    if (
      !value ||
      typeof value !== 'object' ||
      !(SHARED_POOL_MESSAGE_KEY in value)
    ) {
      return;
    }
    const message = value as SharedPoolMessage;
    if (message.type === 'ensure') {
      ensureNativeLoaderWorkersLocal(message.options);
      return;
    }
    if (message.type === 'start') {
      void (async () => {
        try {
          ensureNativeLoaderWorkersLocal(message.options);
          await initialization;
          message.replyPort.postMessage({ ok: true });
        } catch (error) {
          const err = error instanceof Error ? error : new Error(String(error));
          message.replyPort.postMessage({ error: err.message });
        } finally {
          message.replyPort.close();
        }
      })();
    }
  });
}
initMainLoaderPoolHost();

function ensureCompilerBridgeHost(): void {
  if (compilerBridgeHostInitialized) return;
  compilerBridgeHostInitialized = true;
  process.on('workerMessage', (value: unknown) => {
    if (!value || typeof value !== 'object' || !(BRIDGE_CONNECT_KEY in value)) {
      return;
    }
    const { workerThreadId, port } = value as BridgeConnectMessage;
    attachWorkerRequestPort(port, workerThreadId);
  });
}

function getPoolOwner(): number {
  return (poolOwner ??= resolveJsTaskPoolOwner(
    owner,
    supportsCrossThreadMessaging(),
  ));
}

async function startSharedNativeLoaderWorkers(
  targetOwner: number,
): Promise<void> {
  ensureCompilerBridgeHost();
  const { MessageChannel, postMessageToThread } =
    require('node:worker_threads') as typeof import('node:worker_threads');
  const { port1, port2 } = new MessageChannel();
  const resultPromise = new Promise<void>((resolve, reject) => {
    port1.once('message', (response: { ok?: boolean; error?: string }) => {
      if (response?.error) reject(new Error(response.error));
      else resolve();
    });
    port1.once('close', () => {
      reject(new Error('Main thread loader pool handshake closed'));
    });
  });
  void resultPromise.catch(() => {});
  try {
    await postMessageToThread(
      targetOwner,
      {
        [SHARED_POOL_MESSAGE_KEY]: true,
        type: 'start',
        options: sharedWorkerOptions,
        replyPort: port2,
      },
      [port2],
    );
    await resultPromise;
  } finally {
    port1.close();
  }
}

async function startNativeLoaderWorkers(): Promise<void> {
  const targetOwner = getPoolOwner();
  if (targetOwner !== owner) {
    await startSharedNativeLoaderWorkers(targetOwner);
    return;
  }
  await initialization;
}

function ensureNativeLoaderWorkers(options?: WorkerOptions): void {
  const localMaxWorkers = getMaxWorkers();
  const resolvedOptions =
    options ??
    (localMaxWorkers !== undefined
      ? { maxWorkers: localMaxWorkers }
      : undefined);
  const targetOwner = getPoolOwner();
  if (targetOwner !== owner) {
    ensureCompilerBridgeHost();
    if (!sharedWorkerOptions && resolvedOptions) {
      sharedWorkerOptions = resolvedOptions;
    }
    const { postMessageToThread } =
      require('node:worker_threads') as typeof import('node:worker_threads');
    void postMessageToThread(targetOwner, {
      [SHARED_POOL_MESSAGE_KEY]: true,
      type: 'ensure',
      options: sharedWorkerOptions ?? resolvedOptions,
    }).catch(() => {});
    return;
  }
  ensureNativeLoaderWorkersLocal(resolvedOptions);
}

function warnUnserializableCompilerLoaderOptions(
  compiler: Compiler,
  keys: string[],
  error?: string,
): void {
  const fields = keys.map((key) => `\`options.loader.${key}\``).join(', ');
  const detail = error ? `\n${error}` : '';
  compiler
    .getInfrastructureLogger('rspack.JsLoaderRspackPlugin')
    .warn(
      `Some fields in \`options.loader\` (${fields}) are not structured-cloneable and will be omitted in parallel loader workers.${detail}`,
    );
}

export function hasParallelLoaders(compiler: Compiler): boolean {
  return parallelCompilers.has(compiler);
}

export function warnUnserializableBuildInfo(
  compiler: Compiler,
  buildInfo: Record<string, unknown>,
  loaderRequest?: string,
): void {
  if (IS_BROWSER || process.env.WASM) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  try {
    checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    compiler
      .getInfrastructureLogger('rspack.LoaderRunner')
      .warn(
        `Some custom \`module.buildInfo\` fields are not structured-cloneable and will be omitted in parallel loader workers.\n${message}`,
      );
  }
}

export function reportUnserializableCompilerLoaderOptions(
  compiler: Compiler,
  keys: string[],
  error?: string,
): void {
  if (IS_BROWSER || process.env.WASM || keys.length === 0) return;
  if (parallelCompilers.has(compiler)) {
    warnUnserializableCompilerLoaderOptions(compiler, keys, error);
    return;
  }
  unserializableCompilerLoaderWarnings.set(compiler, { keys, error });
}

export function registerParallelLoader(compiler: Compiler): void {
  if (IS_BROWSER || process.env.WASM) return;
  ensureNativeLoaderWorkers();
  if (!parallelCompilers.has(compiler)) {
    parallelCompilers.add(compiler);
    const pendingWarning = unserializableCompilerLoaderWarnings.get(compiler);
    if (pendingWarning) {
      unserializableCompilerLoaderWarnings.delete(compiler);
      warnUnserializableCompilerLoaderOptions(
        compiler,
        pendingWarning.keys,
        pendingWarning.error,
      );
    }
    compiler.hooks.make.tapPromise(
      { name: 'RspackLoaderWorkerPool', stage: Number.NEGATIVE_INFINITY },
      () => startNativeLoaderWorkers(),
    );
  }
}
