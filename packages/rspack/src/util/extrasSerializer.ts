import v8 from 'node:v8';

export const serializeExtraBuffer = (value: unknown): Buffer | undefined => {
  try {
    return v8.serialize(value);
  } catch {
    return undefined;
  }
};

export const deserializeExtraBuffer = (buffer: Uint8Array): unknown =>
  v8.deserialize(buffer);
