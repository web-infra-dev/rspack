import type { MessagePort } from 'node:worker_threads';

export type RpcError = Error & {
  __internal__isAggregateError?: boolean;
  errors?: unknown;
};

export interface RpcResponseMessage {
  type: 'response';
  id: number;
  data: any;
}

export interface RpcResponseErrorMessage {
  type: 'response-error';
  id: number;
  error: RpcError;
}

export interface RpcRequestMessage<TReq = unknown> {
  type: 'request';
  id: number;
  payload: TReq;
}

export interface RpcNotificationMessage<TNotify = unknown> {
  type: 'notification';
  payload: TNotify;
}

export interface RpcNotificationErrorMessage {
  type: 'notification-error';
  error: RpcError;
}

export interface RpcRequestSyncMessage<TSyncReq = unknown> {
  type: 'request-sync';
  id: number;
  payload: TSyncReq;
  sharedBuffer: SharedArrayBuffer;
  responsePort?: MessagePort;
}

export type RpcMessage<TReq = unknown, TSyncReq = TReq, TNotify = TReq> =
  | RpcResponseMessage
  | RpcRequestMessage<TReq>
  | RpcNotificationMessage<TNotify>
  | RpcNotificationErrorMessage
  | RpcResponseErrorMessage
  | RpcRequestSyncMessage<TSyncReq>;
