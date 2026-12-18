import type { MessagePort } from 'node:worker_threads';
import type { CompilationId, CompilerId } from '@rspack/binding';
import { type Compilation, getCompilationById } from '../../Compilation';
import { type Compiler, getCompilerById } from '../../Compiler';
import { WorkerRpcServer } from '../../util/worker/server';
import { ensureWorkerPool, getWorkerPoolId } from '../../worker/pool';
import {
  assertCloneableLoaderOptions,
  markParallelCompiler,
} from '../parallel';
import { pushFormattedDiagnostic, wrapInitialPathInfo } from '../shared';
import { isWasmBinding } from '../utils';
import { flushWorkerLogs } from '../workerShared';
import {
  BRIDGE_CONNECT_KEY,
  RequestType,
  type WorkerRpcRequest,
  type WorkerRpcSyncRequest,
} from './protocol';

const workerServers = new Map<
  number,
  WorkerRpcServer<WorkerRpcRequest, WorkerRpcSyncRequest, never>
>();
let compilerBridgeHostInitialized = false;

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
  const poolId = getWorkerPoolId();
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
  ensureCompilerBridgeHost();
  const ready = ensureWorkerPool();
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
