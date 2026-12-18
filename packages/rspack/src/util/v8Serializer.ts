import { createRequire } from 'node:module';
import { memoize } from './memoize';

export const getV8 = memoize((): typeof import('node:v8') => {
  const require = createRequire(import.meta.url);
  return require('node:v8');
});

export const serializeV8Buffer = (value: unknown): Buffer | undefined => {
  try {
    return getV8().serialize(value);
  } catch {
    return undefined;
  }
};

export const deserializeV8Buffer = (buffer: Uint8Array): unknown =>
  getV8().deserialize(buffer);
