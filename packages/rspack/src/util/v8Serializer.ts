import v8 from 'node:v8';

export const serializeV8Buffer = (value: unknown): Buffer | undefined => {
  try {
    return v8.serialize(value);
  } catch {
    return undefined;
  }
};

export const deserializeV8Buffer = (buffer: Uint8Array): unknown =>
  v8.deserialize(buffer);
