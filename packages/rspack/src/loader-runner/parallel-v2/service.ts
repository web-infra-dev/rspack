import { randomUUID } from 'node:crypto';
import type { MessagePort } from 'node:worker_threads';
import {
  type CompilationId,
  type CompilerId,
  closeJsTaskPool,
  ensureJsTaskPool,
} from '@rspack/binding';
import type { Tinypool } from 'tinypool' with { 'resolution-mode': 'import' };
import { type Compilation, getCompilationById } from '../../Compilation';
import { type Compiler, getCompilerById } from '../../Compiler';
import { WorkerRpcServer } from '../../util/worker/server';
import {
  assertCloneableLoaderOptions,
  getCompilerThreadId,
  markParallelCompiler,
} from '../parallel';
import { createLoaderTinypool } from '../service';
import { pushFormattedDiagnostic, wrapInitialPathInfo } from '../shared';
import { isWasmBinding } from '../utils';
import { flushWorkerLogs } from '../workerShared';
import {
  BRIDGE_CONNECT_KEY,
  RequestType,
  type WorkerRpcRequest,
  type WorkerRpcSyncRequest,
} from './protocol';

const owner = getCompilerThreadId();
const poolId = randomUUID();
const workerServers = new Map<
  number,
  WorkerRpcServer<WorkerRpcRequest, WorkerRpcSyncRequest, never>
>();
let compilerBridgeHostInitialized = false;

let pool: Promise<Tinypool> | undefined;
const ensureLoaderWorkerPool = () => {
  if (pool) {
    return pool;
  }
  ensureJsTaskPool(owner);
  ensureCompilerBridgeHost();
  let createdPool: Tinypool | undefined;
  return (pool = createLoaderTinypool('parallelV2Worker.js', {
    ownerThreadId: owner,
    poolId,
  })
    .then(async (workerPool) => {
      createdPool = workerPool;
      let warmingUp = true;
      let rejectWarmup: ((error: unknown) => void) | undefined;
      const warmupError = new Promise<never>((_resolve, reject) => {
        rejectWarmup = reject;
      });
      void warmupError.catch(() => {});

      // Keep a pool-level `error` listener both during warm-up and after:
      // Tinypool emits `error` on the pool whenever a worker without an active
      // Tinypool task fails (including sibling workers booting during warm-up,
      // and all native-MPMC tasks after warm-up).
      workerPool.on('error', (error: unknown) => {
        if (warmingUp) {
          rejectWarmup?.(error);
        }
      });

      const warmupRun = workerPool.run(undefined);
      void warmupRun.catch(() => {});
      try {
        await Promise.race([warmupRun, warmupError]);
      } finally {
        warmingUp = false;
      }
      return workerPool;
    })
    .catch(async (error) => {
      closeJsTaskPool(owner);
      if (createdPool) {
        await createdPool.destroy().catch(() => {});
      }
      throw error;
    }));
};

type BridgeConnectMessage = {
  [BRIDGE_CONNECT_KEY]: true;
  poolId: string;
  workerThreadId: number;
  port: MessagePort;
};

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

function handleAsyncRequest(payload: WorkerRpcRequest): unknown {
  switch (payload.requestType) {
    case RequestType.EmitDiagnostic: {
      const [compilationId, diagnostic, moduleIdentifier] = payload.data;
      pushFormattedDiagnostic(
        requireCompilation(compilationId),
        diagnostic,
        moduleIdentifier,
      );
      return undefined;
    }
    case RequestType.TakeModuleExecutionResult: {
      const [compilerId, id] = payload.data;
      const result =
        requireCompiler(compilerId).__internal__takeModuleExecutionResult(id);
      if (!result) return undefined;
      if (!result.ok) {
        if (result.error != null) throw result.error;
        return undefined;
      }
      return result.exports;
    }
    case RequestType.FlushLogs: {
      const [compilationId, logs] = payload.data;
      flushWorkerLogs(requireCompilation(compilationId), logs);
      return undefined;
    }
    default:
      throw new Error(
        `Unknown async request type: ${(payload as { requestType: string }).requestType}`,
      );
  }
}

function handleSyncRequest(payload: WorkerRpcSyncRequest): unknown {
  switch (payload.requestType) {
    case RequestType.CompilationGetHash: {
      const [compilationId] = payload.data;
      return requireCompilation(compilationId).hash;
    }
    case RequestType.CompilationGetPath: {
      const [compilationId, filename, data] = payload.data;
      return requireCompilation(compilationId).getPath(filename, data);
    }
    case RequestType.CompilationGetPathWithInfo: {
      const [compilationId, filename, data, initialInfo] = payload.data;
      return requireCompilation(compilationId).getPathWithInfo(
        wrapInitialPathInfo(filename, initialInfo),
        data,
      );
    }
    case RequestType.CompilationGetAssetPath: {
      const [compilationId, filename, data] = payload.data;
      return requireCompilation(compilationId).getAssetPath(filename, data);
    }
    case RequestType.CompilationGetAssetPathWithInfo: {
      const [compilationId, filename, data, initialInfo] = payload.data;
      return requireCompilation(compilationId).getAssetPathWithInfo(
        wrapInitialPathInfo(filename, initialInfo),
        data,
      );
    }
    case RequestType.GetLoaderOptionsError: {
      const [compilerId, ident, loaderRequest] = payload.data;
      const options =
        requireCompiler(compilerId).__internal__ruleSet.references.get(ident);
      return assertCloneableLoaderOptions(options, loaderRequest);
    }
    default:
      throw new Error(
        `Unknown sync request type: ${(payload as { requestType: string }).requestType}`,
      );
  }
}

function attachWorkerRequestPort(
  port: MessagePort,
  workerThreadId: number,
): void {
  workerServers.get(workerThreadId)?.close();
  const server = new WorkerRpcServer<
    WorkerRpcRequest,
    WorkerRpcSyncRequest,
    never
  >(port, {
    onRequest: handleAsyncRequest,
    onSyncRequest: handleSyncRequest,
    onClose() {
      if (workerServers.get(workerThreadId) === server) {
        workerServers.delete(workerThreadId);
      }
    },
  });
  // Do not keep the owner event loop alive once builds finish; must run after
  // `new WorkerRpcServer(...)` because `port.on('message')` implicitly refs it.
  port.unref();
  workerServers.set(workerThreadId, server);
}

function ensureCompilerBridgeHost(): void {
  if (compilerBridgeHostInitialized) return;
  compilerBridgeHostInitialized = true;
  process.on('workerMessage', (value: unknown) => {
    if (!value || typeof value !== 'object' || !(BRIDGE_CONNECT_KEY in value)) {
      return;
    }
    const {
      poolId: messagePoolId,
      workerThreadId,
      port,
    } = value as BridgeConnectMessage;
    if (messagePoolId !== poolId) {
      return;
    }
    attachWorkerRequestPort(port, workerThreadId);
  });
}

export function registerParallelLoader(compiler: Compiler): void {
  if (IS_BROWSER || isWasmBinding()) return;
  const ready = ensureLoaderWorkerPool();
  void ready.catch(() => {});
  if (markParallelCompiler(compiler)) {
    compiler.hooks.make.tapPromise(
      { name: 'RspackLoaderWorkerPool', stage: Number.NEGATIVE_INFINITY },
      async () => {
        await ready;
      },
    );
  }
}
