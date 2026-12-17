import { deserializeV8Buffer, serializeV8Buffer } from './v8Serializer';

export interface EncodedExtras {
  keepKeys?: string[];
  bufferKeys?: string[];
  bufferValues?: Buffer[];
  jsonKeys?: string[];
  jsonValues?: string[];
}

export interface EncodeExtrasOptions {
  skipKeys?: ReadonlySet<string>;
  isUntouchedKey?: (source: Record<string, unknown>, key: string) => boolean;
}

const MAX_PLAIN_JSON_DEPTH = 16;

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
  const keys = Object.keys(source);
  const skipKeys = options?.skipKeys;
  const isUntouchedKey = options?.isUntouchedKey;
  let keepKeys: string[] | undefined;
  let bufferKeys: string[] | undefined;
  let bufferValues: Buffer[] | undefined;
  let jsonKeys: string[] | undefined;
  let jsonValues: string[] | undefined;

  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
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
          if (jsonKeys === undefined) {
            jsonKeys = [];
            jsonValues = [];
          }
          jsonKeys.push(key);
          jsonValues!.push(json);
          continue;
        }
      } catch {
        // Fall through to v8.serialize if a getter threw during stringify.
      }
    }
    const buffer = serializeV8Buffer(value);
    if (buffer !== undefined) {
      if (bufferKeys === undefined) {
        bufferKeys = [];
        bufferValues = [];
      }
      bufferKeys.push(key);
      bufferValues!.push(buffer);
      continue;
    }
    try {
      const json = JSON.stringify(value);
      if (json !== undefined) {
        if (jsonKeys === undefined) {
          jsonKeys = [];
          jsonValues = [];
        }
        jsonKeys.push(key);
        jsonValues!.push(json);
      }
    } catch {
      // Skip values that cannot be serialized via v8 or JSON.
    }
  }

  if (
    keepKeys === undefined &&
    bufferKeys === undefined &&
    jsonKeys === undefined
  ) {
    return undefined;
  }
  return { keepKeys, bufferKeys, bufferValues, jsonKeys, jsonValues };
};
