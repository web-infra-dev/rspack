import { createRequire } from 'node:module';
import path from 'node:path';
import type { MessagePort } from 'node:worker_threads';
import {
  closeJsTaskPool,
  ensureJsTaskPool,
  formatDiagnostic,
  type CompilationId,
  type CompilerId,
} from '@rspack/binding';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { pickCustomBuildInfoFields } from '../BuildInfo';
import { type Compilation, getCompilationById } from '../Compilation';
import { type Compiler, getCompilerById } from '../Compiler';
import type { Diagnostic } from '../config/adapterRuleUse';
import { LOG_SYMBOL } from '../logging/Logger';
import { attachRpcServer, type RpcServer, serializeError } from './channel';
import {
  BRIDGE_CONNECT_KEY,
  checkCloneableProps,
  RequestType,
  readAdditionalData,
  serializeCompilerLoaderOptionsForParallel,
  type WorkerLogEntry,
  type WorkerRpcRequest,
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
const workerServers = new Map<number, RpcServer>();

type BridgeConnectMessage = {
  [BRIDGE_CONNECT_KEY]: true;
  workerThreadId: number;
  port: MessagePort;
};

let pool: Tinypool | undefined;
let initialization: Promise<void> | undefined;
let workerPoolFailed = false;
let compilerBridgeHostInitialized = false;

const watchedThreads = new WeakSet<object>();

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

function attachWorkerRequestPort(
  port: MessagePort,
  workerThreadId: number,
): void {
  const previous = workerServers.get(workerThreadId);
  if (previous) {
    previous.close();
  }
  const server = attachRpcServer<WorkerRpcRequest>(port, {
    onRequest: ({ requestType, compilerId, compilationId, data }) =>
      handleAsyncRequest(requestType, compilerId, compilationId, data),
    onSyncRequest: ({ requestType, compilationId, data }) =>
      handleSyncRequest(requestType, compilationId, data),
    onClose: () => {
      if (workerServers.get(workerThreadId) === server) {
        workerServers.delete(workerThreadId);
      }
    },
  });
  workerServers.set(workerThreadId, server);
}

function watchPoolThreads(workerPool: Tinypool): void {
  for (const worker of workerPool.threads) {
    if (watchedThreads.has(worker)) continue;
    watchedThreads.add(worker);
    const id = worker.threadId;
    worker.once('exit', (code) => {
      workerServers.get(id)?.close();
      workerServers.delete(id);
      if (!workerPoolFailed) {
        // process.exit() does not emit Node's error event. Notify Tinypool
        // if it has not already removed this thread after an error.
        if (workerPool.threads.includes(worker)) {
          worker.emit('error', new Error(`Loader worker exited (${code})`));
        }
        watchPoolThreads(workerPool);
      }
    });
  }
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

function ensureNativeLoaderWorkers(): void {
  if (initialization) return;
  ensureJsTaskPool(owner);
  ensureCompilerBridgeHost();
  initialization = import('tinypool')
    .then(async ({ Tinypool }) => {
      const configuredMaxWorkers = getMaxWorkers();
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
        workerData: { ownerThreadId: owner },
      });
      // Idle-thread failures are reported here; exit performs native cleanup and
      // starts a replacement thread managed by Tinypool.
      pool.on('error', () => {});
      watchPoolThreads(pool);
      await pool.run(undefined);
    })
    .catch(async (error) => {
      workerPoolFailed = true;
      closeJsTaskPool(owner);
      await pool?.destroy();
      throw error;
    });
  void initialization.catch(() => {});
}

async function startNativeLoaderWorkers(): Promise<void> {
  await initialization;
}

export function hasParallelLoaders(compiler: Compiler): boolean {
  return parallelCompilers.has(compiler);
}

export function assertCloneableBuildInfo(
  buildInfo: Record<string, unknown>,
  loaderRequest?: string,
): void {
  if (IS_BROWSER || process.env.WASM) return;
  const custom = pickCustomBuildInfoFields(buildInfo);
  if (Object.keys(custom).length === 0) return;
  checkCloneableProps({ 'module.buildInfo': custom }, loaderRequest ?? '');
}

export function registerParallelLoader(compiler: Compiler): void {
  if (IS_BROWSER || process.env.WASM) return;
  ensureNativeLoaderWorkers();
  if (!parallelCompilers.has(compiler)) {
    parallelCompilers.add(compiler);
    compiler.hooks.make.tapPromise(
      { name: 'RspackLoaderWorkerPool', stage: Number.NEGATIVE_INFINITY },
      () => startNativeLoaderWorkers(),
    );
  }
}
