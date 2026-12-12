import type { CompilationId, CompilerId } from '@rspack/binding';
import type { Diagnostic } from '../config/adapterRuleUse';
import type { OutputNormalized } from '../config/normalization';
import type { Mode } from '../config/types';
import type { LogTypeEnum } from '../logging/Logger';
import type { WorkerRpcPayload } from '../util/worker/client';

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

export interface WorkerCompilerOptions {
  mode: Mode | undefined;
  experimentsCss: boolean | undefined;
  rootContext: string;
  loaderOptions: Record<string, unknown> | undefined;
  outputOptions: {
    environment: OutputNormalized['environment'];
    hashSalt: OutputNormalized['hashSalt'];
    hashFunction: OutputNormalized['hashFunction'];
    hashDigest: OutputNormalized['hashDigest'];
    hashDigestLength: OutputNormalized['hashDigestLength'];
  };
}

export interface WorkerLogEntry {
  name: string;
  type: LogTypeEnum;
  args: any[];
}

export interface LoaderRequestMap {
  [RequestType.EmitDiagnostic](
    compilerId: CompilerId,
    compilationId: CompilationId,
    diagnostic: Diagnostic,
    moduleIdentifier: string,
  ): void;
  [RequestType.TakeModuleExecutionResult](
    compilerId: CompilerId,
    compilationId: CompilationId,
    id: number,
  ): unknown;
  [RequestType.FlushLogs](
    compilerId: CompilerId,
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
