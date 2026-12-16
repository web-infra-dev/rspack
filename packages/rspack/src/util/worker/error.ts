import type { WorkerError } from './types';

type SerializedAggregateErrorMember =
  | {
      __internal__type: 'error';
      value: WorkerError;
    }
  | {
      __internal__type: 'value';
      value: unknown;
    };

function serializeAggregateErrorMember(
  value: unknown,
): SerializedAggregateErrorMember {
  return value instanceof Error
    ? {
        __internal__type: 'error',
        value: serializeErrorWithoutCloneCheck(value),
      }
    : {
        __internal__type: 'value',
        value,
      };
}

function serializeErrorWithoutCloneCheck(error: unknown): WorkerError {
  if (
    error instanceof Error ||
    (error && typeof error === 'object' && 'message' in error)
  ) {
    // Consider object with message property as an error
    const serializedError = {
      ...error,
      name: (error as Error).name,
      stack: (error as Error).stack,
      message: (error as Error).message,
    } as WorkerError;
    if (error instanceof AggregateError) {
      serializedError.__internal__isAggregateError = true;
      serializedError.errors = error.errors.map(serializeAggregateErrorMember);
    } else {
      delete serializedError.__internal__isAggregateError;
    }
    return serializedError;
  }

  if (typeof error === 'string') {
    return {
      name: 'Error',
      message: error,
    };
  }

  throw new Error(
    'Failed to serialize error, only string, Error instances and objects with a message property are supported',
  );
}

export function serializeError(error: unknown): WorkerError {
  try {
    const serializedError = serializeErrorWithoutCloneCheck(error);
    structuredClone(serializedError);
    return serializedError;
  } catch (serializationError) {
    const reason =
      serializationError instanceof Error
        ? serializationError.message
        : 'unknown reason';
    return serializeErrorWithoutCloneCheck(
      new Error(`Failed to serialize error: ${reason}`),
    );
  }
}

function deserializeAggregateErrorMember(
  member: SerializedAggregateErrorMember,
): unknown {
  return member.__internal__type === 'error'
    ? deserializeError(member.value)
    : member.value;
}

export function deserializeError(error: WorkerError): WorkerError {
  const { __internal__isAggregateError, errors, ...properties } = error;
  const shouldDeserializeAsAggregate =
    __internal__isAggregateError === true && Array.isArray(errors);
  const deserializedError = (
    shouldDeserializeAsAggregate
      ? new AggregateError(
          errors.map(deserializeAggregateErrorMember),
          error.message,
        )
      : new Error(error.message)
  ) as WorkerError;
  Object.assign(deserializedError, properties);
  if (!shouldDeserializeAsAggregate && errors !== undefined) {
    deserializedError.errors = errors;
  }
  return deserializedError;
}
