import type { MessagePort } from 'node:worker_threads';

export type WorkerError = Error & {
  __internal__isAggregateError?: boolean;
  errors?: unknown;
};

export interface WorkerResponseMessage {
  type: 'response';
  id: number;
  data: any;
}

export interface WorkerResponseErrorMessage {
  type: 'response-error';
  id: number;
  error: WorkerError;
}

export interface WorkerRequestMessage<TReq = unknown> {
  type: 'request';
  id: number;
  payload: TReq;
}

export interface WorkerNotificationMessage<TNotify = unknown> {
  type: 'notification';
  payload: TNotify;
}

export interface WorkerNotificationErrorMessage {
  type: 'notification-error';
  error: WorkerError;
}

export interface WorkerRequestSyncMessage<TSyncReq = unknown> {
  type: 'request-sync';
  id: number;
  payload: TSyncReq;
  sharedBuffer: SharedArrayBuffer;
  responsePort?: MessagePort;
}

export type WorkerMessage<TReq = unknown, TSyncReq = TReq, TNotify = TReq> =
  | WorkerResponseMessage
  | WorkerRequestMessage<TReq>
  | WorkerNotificationMessage<TNotify>
  | WorkerNotificationErrorMessage
  | WorkerResponseErrorMessage
  | WorkerRequestSyncMessage<TSyncReq>;
