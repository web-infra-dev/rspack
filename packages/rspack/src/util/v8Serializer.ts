import { memoize } from './memoize';

export const getV8 = memoize(() => process.getBuiltinModule('node:v8'));

export const serializeV8Buffer = (value: unknown): Buffer | undefined => {
  try {
    return getV8().serialize(value);
  } catch {
    return undefined;
  }
};

export const deserializeV8Buffer = (buffer: Uint8Array): unknown =>
  getV8().deserialize(buffer);
