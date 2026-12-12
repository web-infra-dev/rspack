import type { OutputNormalized } from '../config/normalization';
import type { Mode } from '../config/types';
import type { Logger } from '../logging/Logger';
import type { ResolveRequest } from '../Resolver';
import type { WorkerError } from '../util/worker/types';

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

export enum RequestType {
  AddDependency = 'AddDependency',
  AddContextDependency = 'AddContextDependency',
  AddMissingDependency = 'AddMissingDependency',
  AddBuildDependency = 'AddBuildDependency',
  GetDependencies = 'GetDependencies',
  GetContextDependencies = 'GetContextDependencies',
  GetMissingDependencies = 'GetMissingDependencies',
  ClearDependencies = 'ClearDependencies',
  Resolve = 'Resolve',
  GetResolve = 'GetResolve',
  GetLogger = 'GetLogger',
  EmitError = 'EmitError',
  EmitWarning = 'EmitWarning',
  EmitFile = 'EmitFile',
  EmitDiagnostic = 'EmitDiagnostic',
  SetCacheable = 'SetCacheable',
  ImportModule = 'ImportModule',
  UpdateLoaderObjects = 'UpdateLoaderObjects',
  UpdateBuildInfo = 'UpdateBuildInfo',
  CompilationGetPath = 'CompilationGetPath',
  CompilationGetPathWithInfo = 'CompilationGetPathWithInfo',
  CompilationGetAssetPath = 'CompilationGetAssetPath',
  CompilationGetAssetPathWithInfo = 'CompilationGetAssetPathWithInfo',
}

export type WorkerNotificationRequestType =
  | RequestType.AddDependency
  | RequestType.AddContextDependency
  | RequestType.AddMissingDependency
  | RequestType.AddBuildDependency
  | RequestType.ClearDependencies
  | RequestType.GetLogger
  | RequestType.EmitWarning
  | RequestType.EmitError
  | RequestType.UpdateLoaderObjects
  | RequestType.UpdateBuildInfo;

export type HandleIncomingRequest = (
  requestType: RequestType,
  ...args: any[]
) => any;

// content, sourceMap, additionalData
export type WorkerArgs = any[];

export interface WorkerRpcRequest {
  requestType: RequestType;
  data: WorkerArgs;
}

export interface WorkerDoneNotification {
  requestType: 'done';
  data: WorkerArgs;
}

export interface WorkerDoneErrorNotification {
  requestType: 'done-error';
  data: [error: WorkerError];
}

export type WorkerRpcNotification =
  | {
      requestType: WorkerNotificationRequestType;
      data: WorkerArgs;
    }
  | WorkerDoneNotification
  | WorkerDoneErrorNotification;

export interface LoaderRequestMap {
  [RequestType.Resolve](
    context: string,
    request: string,
  ): Promise<[string | false | undefined, ResolveRequest | undefined]>;
  [RequestType.GetResolve](
    options: any,
    context: string,
    request: string,
  ): Promise<[string | false | undefined, ResolveRequest | undefined]>;
  [RequestType.EmitFile](
    name: string,
    content: any,
    sourceMap?: any,
    assetInfo?: any,
  ): void;
  [RequestType.EmitDiagnostic](diagnostic: any): void;
  [RequestType.SetCacheable](flag: boolean): void;
  [RequestType.ImportModule](request: string, options?: any): Promise<any>;
}

export interface LoaderSyncRequestMap {
  [RequestType.GetDependencies](): string[];
  [RequestType.GetContextDependencies](): string[];
  [RequestType.GetMissingDependencies](): string[];
  [RequestType.CompilationGetPath](filename: string, data?: any): string;
  [RequestType.CompilationGetPathWithInfo](
    filename: string,
    data?: any,
    info?: Record<string, any>,
  ): { path: string; info: Record<string, any> };
  [RequestType.CompilationGetAssetPath](filename: string, data?: any): string;
  [RequestType.CompilationGetAssetPathWithInfo](
    filename: string,
    data?: any,
    info?: Record<string, any>,
  ): { path: string; info: Record<string, any> };
}

export interface LoaderNotificationMap {
  [RequestType.AddDependency](file: string): void;
  [RequestType.AddContextDependency](context: string): void;
  [RequestType.AddMissingDependency](missing: string): void;
  [RequestType.AddBuildDependency](file: string): void;
  [RequestType.ClearDependencies](): void;
  [RequestType.GetLogger](
    id: number,
    name: any,
    method: keyof Logger,
    args: unknown[],
  ): void;
  [RequestType.EmitError](error: WorkerError): void;
  [RequestType.EmitWarning](warning: WorkerError): void;
  [RequestType.UpdateLoaderObjects](
    updates: {
      data: any;
      normalExecuted: boolean;
      pitchExecuted: boolean;
      filterMatched: boolean;
    }[],
  ): void;
  [RequestType.UpdateBuildInfo](buildInfo: Record<string, unknown>): void;
  done(...data: WorkerArgs): void;
  'done-error'(error: WorkerError): void;
}
