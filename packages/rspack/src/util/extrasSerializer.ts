import v8 from 'node:v8';

export const deserializeExtraBuffer = (buffer: Uint8Array): unknown =>
  v8.deserialize(buffer);
