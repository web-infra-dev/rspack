import type { Compiler } from '../../Compiler';

export interface WorkerJob {
  compiler: Compiler;
  module: string;
  method: string;
  args: unknown[];
  key?: string;
  transferList?: readonly ArrayBuffer[];
}

export interface JobRunner {
  run(job: WorkerJob): Promise<unknown>;
}

export type EncodedError = [
  type: string,
  message: string,
  stack: string | undefined,
  fields: Record<string, unknown>,
];

export type JobMessage = [
  id: number,
  module: string,
  method: string,
  args: unknown[],
];

export type ResponseMessage =
  | [id: number, ok: true, value: unknown]
  | [id: number, ok: false, error: EncodedError];

export class WorkerJobCloneError extends Error {
  code = 'ERR_WEBPACK_WORKER_JOB_CLONE';

  constructor(message: string) {
    super(message);
    this.name = 'WorkerJobCloneError';
  }
}

export function createEndingError(): Error {
  return new Error('The worker pool is ending');
}

export function toError(value: unknown): Error {
  if (
    typeof value === 'object' &&
    value !== null &&
    'message' in value &&
    typeof value.message === 'string'
  ) {
    return value as Error;
  }
  return new Error(
    `(Emitted value instead of an instance of Error) ${String(value)}`,
  );
}

export function toPostError(value: unknown): Error {
  const error = toError(value);
  return error.name === 'DataCloneError'
    ? new WorkerJobCloneError(error.message)
    : error;
}

export function encodeError(value: unknown): EncodedError {
  const error = toError(value);
  const fields: Record<string, unknown> = {};
  for (const key of Object.keys(error)) {
    try {
      fields[key] = structuredClone(error[key as keyof Error]);
    } catch {
      continue;
    }
  }
  return [
    error.constructor?.name || error.name || 'Error',
    error.message,
    error.stack,
    fields,
  ];
}

function createNativeError(type: string, message: string): Error {
  if (type === 'AggregateError') return new AggregateError([], message);
  const Native = (globalThis as Record<string, unknown>)[type];
  if (typeof Native === 'function' && Native.prototype instanceof Error) {
    return new (Native as ErrorConstructor)(message);
  }
  return new Error(message);
}

export function decodeError([
  type,
  message,
  stack,
  fields,
]: EncodedError): Error {
  const error = createNativeError(type, message);
  if (stack !== undefined) {
    Reflect.defineProperty(error, 'stack', {
      value: stack,
      writable: true,
      configurable: true,
    });
  }
  for (const [key, value] of Object.entries({ type, ...fields })) {
    Reflect.defineProperty(error, key, {
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  }
  return error;
}

export function callExport(
  exports: Record<string, unknown>,
  module: string,
  method: string,
  args: unknown[],
  context: object,
): unknown {
  const fn = exports[method];
  if (typeof fn !== 'function') {
    throw new Error(`${module} has no export named ${method}`);
  }
  return Reflect.apply(fn, context, args);
}
