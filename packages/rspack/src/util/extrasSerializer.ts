import { deserializeV8Buffer, serializeV8Buffer } from './v8Serializer';

export interface EncodedExtras {
  keepKeys?: string[];
  keys?: string[];
  jsonValues?: string[];
  bufferValues?: Array<Buffer | undefined>;
}

export interface EncodeExtrasOptions {
  skipKeys?: ReadonlySet<string>;
  isUntouchedKey?: (source: Record<string, unknown>, key: string) => boolean;
  includeBuffers?: boolean;
}

const MAX_PLAIN_JSON_DEPTH = 16;

const omitBigIntReplacer = (_key: string, val: unknown): unknown =>
  typeof val === 'bigint' ? undefined : val;

// Fast path tries plain JSON.stringify(value) without a replacer; only falls
// back to omitBigIntReplacer (to drop nested BigInt fields) when stringify throws.
const stringifyJsonWithFallback = (value: unknown): string | undefined => {
  try {
    return JSON.stringify(value);
  } catch {
    return JSON.stringify(value, omitBigIntReplacer);
  }
};

// Fast recursive check that only accepts values whose JSON.stringify output
// round-trips without loss (plain objects/arrays, finite non--0 numbers, strings,
// booleans, null). Anything else (Set, Map, Date, RegExp, BigInt, Uint8Array,
// circular/deep graphs, sparse arrays, -0/NaN/Infinity, toJSON) goes to v8.serialize.
export const isPlainJsonValue = (value: unknown, depth = 0): boolean => {
  if (value === null) {
    return true;
  }
  const type = typeof value;
  if (type === 'string' || type === 'boolean') {
    return true;
  }
  if (type === 'number') {
    return Number.isFinite(value) && !Object.is(value, -0);
  }
  if (type !== 'object' || depth >= MAX_PLAIN_JSON_DEPTH) {
    return false;
  }
  if (Array.isArray(value)) {
    if (Object.getPrototypeOf(value) !== Array.prototype) {
      return false;
    }
    const len = value.length;
    for (let i = 0; i < len; i++) {
      if (!(i in value) || !isPlainJsonValue(value[i], depth + 1)) {
        return false;
      }
    }
    return true;
  }
  const proto = Object.getPrototypeOf(value);
  if (proto !== Object.prototype && proto !== null) {
    return false;
  }
  const record = value as Record<string, unknown>;
  if (typeof record.toJSON === 'function') {
    return false;
  }
  for (const key in record) {
    if (!Object.hasOwn(record, key)) {
      continue;
    }
    const prop = record[key];
    if (
      prop === undefined ||
      typeof prop === 'function' ||
      typeof prop === 'symbol'
    ) {
      return false;
    }
    if (!isPlainJsonValue(prop, depth + 1)) {
      return false;
    }
  }
  return true;
};

export const decodeExtra = (
  raw: string | Uint8Array | null | undefined,
): unknown => {
  if (typeof raw === 'string') {
    return JSON.parse(raw);
  }
  if (raw != null) {
    return deserializeV8Buffer(raw);
  }
  return undefined;
};

export const encodeExtras = (
  source: Record<string, unknown>,
  options?: EncodeExtrasOptions,
): EncodedExtras | undefined => {
  const sourceKeys = Object.keys(source);
  const skipKeys = options?.skipKeys;
  const isUntouchedKey = options?.isUntouchedKey;
  const includeBuffers = options?.includeBuffers ?? true;
  let keepKeys: string[] | undefined;
  let keys: string[] | undefined;
  let jsonValues: string[] | undefined;
  let bufferValues: Array<Buffer | undefined> | undefined;

  const pushEncoded = (key: string, json: string, buffer?: Buffer) => {
    if (keys === undefined) {
      keys = [];
      jsonValues = [];
    }
    const index = keys.length;
    keys.push(key);
    jsonValues!.push(json);
    if (buffer !== undefined) {
      if (bufferValues === undefined) {
        bufferValues = new Array<Buffer | undefined>(index).fill(undefined);
      }
      bufferValues.push(buffer);
    } else if (bufferValues !== undefined) {
      bufferValues.push(undefined);
    }
  };

  for (let i = 0; i < sourceKeys.length; i++) {
    const key = sourceKeys[i];
    if (skipKeys !== undefined && skipKeys.has(key)) {
      continue;
    }
    if (isUntouchedKey !== undefined && isUntouchedKey(source, key)) {
      if (keepKeys === undefined) {
        keepKeys = [];
      }
      keepKeys.push(key);
      continue;
    }
    const value = source[key];
    if (
      value === undefined ||
      typeof value === 'function' ||
      typeof value === 'symbol'
    ) {
      continue;
    }
    if (!includeBuffers) {
      if (typeof value === 'bigint') {
        continue;
      }
      try {
        const json = stringifyJsonWithFallback(value);
        if (json !== undefined) {
          pushEncoded(key, json);
        }
      } catch (err) {
        console.warn(
          `[Rspack] Failed to serialize extra property "${key}", skipping:`,
          err,
        );
      }
      continue;
    }
    let isPlain = false;
    try {
      isPlain = isPlainJsonValue(value, 0);
    } catch {
      // Fall through to v8.serialize / JSON fallback for throwing getters.
    }
    if (isPlain) {
      try {
        const json = JSON.stringify(value);
        if (json !== undefined) {
          pushEncoded(key, json);
          continue;
        }
      } catch {
        // Fall through to v8.serialize if a getter threw during stringify.
      }
    }
    const buffer = serializeV8Buffer(value);
    if (buffer !== undefined) {
      // Retain any JSON-serializable subset alongside the ephemeral V8 buffer
      // so persistent cache (which skips buffers) keeps backwards-compatible
      // metadata; values with no JSON representation store "".
      let json = '';
      if (typeof value !== 'bigint') {
        try {
          json = stringifyJsonWithFallback(value) ?? '';
        } catch {
          // Circular or non-JSON-serializable values still sync via V8 buffer.
        }
      }
      pushEncoded(key, json, buffer);
      continue;
    }
    try {
      const json = stringifyJsonWithFallback(value);
      if (json !== undefined) {
        pushEncoded(key, json);
      }
    } catch (err) {
      console.warn(
        `[Rspack] Failed to serialize extra property "${key}", skipping:`,
        err,
      );
    }
  }

  if (keepKeys === undefined && keys === undefined) {
    return undefined;
  }
  return { keepKeys, keys, jsonValues, bufferValues };
};
