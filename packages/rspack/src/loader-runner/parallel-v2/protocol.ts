import type { CompilationId, CompilerId } from '@rspack/binding';
import type { Diagnostic } from '../../config/adapterRuleUse';
import type { WorkerRpcPayload } from '../../util/worker/client';
import type { WorkerLogEntry } from '../workerShared';

export const BRIDGE_CONNECT_KEY = '__rspackLoaderBridgeConnect';

export enum RequestType {
  EmitDiagnostic = 'EmitDiagnostic',
  TakeModuleExecutionResult = 'TakeModuleExecutionResult',
  FlushLogs = 'FlushLogs',
  CompilationGetHash = 'CompilationGetHash',
  CompilationGetPath = 'CompilationGetPath',
  CompilationGetPathWithInfo = 'CompilationGetPathWithInfo',
  CompilationGetAssetPath = 'CompilationGetAssetPath',
  CompilationGetAssetPathWithInfo = 'CompilationGetAssetPathWithInfo',
  GetLoaderOptionsError = 'GetLoaderOptionsError',
}

export interface LoaderRequestMap {
  [RequestType.EmitDiagnostic](
    compilationId: CompilationId,
    diagnostic: Diagnostic,
    moduleIdentifier: string,
  ): void;
  [RequestType.TakeModuleExecutionResult](
    compilerId: CompilerId,
    id: number,
  ): unknown;
  [RequestType.FlushLogs](
    compilationId: CompilationId,
    logs: WorkerLogEntry[],
  ): void;
}

export interface LoaderSyncRequestMap {
  [RequestType.CompilationGetHash](compilationId: CompilationId): string | null;
  [RequestType.CompilationGetPath](
    compilationId: CompilationId,
    filename: string,
    data?: Record<string, any>,
  ): string;
  [RequestType.CompilationGetPathWithInfo](
    compilationId: CompilationId,
    filename: string,
    data?: Record<string, any>,
    info?: Record<string, any>,
  ): { path: string; info: Record<string, any> };
  [RequestType.CompilationGetAssetPath](
    compilationId: CompilationId,
    filename: string,
    data?: Record<string, any>,
  ): string;
  [RequestType.CompilationGetAssetPathWithInfo](
    compilationId: CompilationId,
    filename: string,
    data?: Record<string, any>,
    info?: Record<string, any>,
  ): { path: string; info: Record<string, any> };
  [RequestType.GetLoaderOptionsError](
    compilerId: CompilerId,
    ident: string,
    loaderRequest: string,
  ): never;
}

export type WorkerRpcRequest = WorkerRpcPayload<LoaderRequestMap>;
export type WorkerRpcSyncRequest = WorkerRpcPayload<LoaderSyncRequestMap>;
