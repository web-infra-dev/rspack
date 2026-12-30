import { deserialize, serialize } from 'node:v8';
import type { JsCallRequest } from '@rspack/binding';
import { serializeError } from '../util/worker/error';
import { callWorkerModule } from './module';
import type { WorkerCallResponse } from './types';

function isCloneable(value: unknown): boolean {
  try {
    serialize(value);
    return true;
  } catch {
    return false;
  }
}

function toCloneable(value: unknown): unknown {
  if (!(value instanceof Error)) {
    return isCloneable(value) ? value : String(value);
  }
  const error =
    value instanceof AggregateError
      ? new AggregateError(value.errors.map(toCloneable), value.message)
      : new Error(value.message);
  const properties = Object.entries(value).filter(([, property]) =>
    isCloneable(property),
  );
  return Object.assign(error, Object.fromEntries(properties), {
    name: value.name,
    stack: value.stack,
  });
}

function encodeError(value: unknown): Buffer {
  const error = toCloneable(value);
  const hasMessage =
    typeof error === 'object' && error !== null && 'message' in error;
  return serialize({
    ok: false,
    error: serializeError(hasMessage ? error : String(error)),
  } satisfies WorkerCallResponse);
}

export async function executeWorkerCall({
  module,
  method,
  args,
}: JsCallRequest): Promise<Buffer> {
  try {
    const value = await callWorkerModule(module, method, deserialize(args));
    return serialize({ ok: true, value } satisfies WorkerCallResponse);
  } catch (error) {
    return encodeError(error);
  }
}
