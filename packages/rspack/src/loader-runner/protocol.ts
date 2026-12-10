import type {
  RpcError,
  RpcMessage,
  RpcNotificationMessage,
  RpcRequestMessage,
  RpcRequestSyncMessage,
} from '../util/worker/types';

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
  error: RpcError;
}

export type WorkerRpcNotification =
  | {
      requestType: WorkerNotificationRequestType;
      data: WorkerArgs;
    }
  | WorkerDoneNotification
  | WorkerDoneErrorNotification;

export type WorkerRequestMessage = RpcRequestMessage<WorkerRpcRequest>;
export type WorkerNotificationMessage =
  RpcNotificationMessage<WorkerRpcNotification>;
export type WorkerRequestSyncMessage = RpcRequestSyncMessage<WorkerRpcRequest>;
export type WorkerMessage = RpcMessage<
  WorkerRpcRequest,
  WorkerRpcRequest,
  WorkerRpcNotification
>;
