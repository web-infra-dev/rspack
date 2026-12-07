import { inspect } from 'node:util';
import { expect, it } from 'rstack/test';
import { createDescriptionFileData } from '../../src/util/createDescriptionFileData';

function trackedDescription(source: Record<string, unknown>) {
  const calls: (string | undefined)[] = [];
  function read(): string[];
  function read(key: string): unknown;
  function read(key?: string): unknown {
    calls.push(key);
    if (key === undefined) return Object.keys(source);
    return Object.hasOwn(source, key)
      ? structuredClone(source[key])
      : undefined;
  }
  return { data: createDescriptionFileData(read), calls };
}

it('reads only requested fields and caches both values and misses', () => {
  const { data, calls } = trackedDescription({
    name: 'pkg',
    custom: [1],
    nullable: null,
  });
  expect(calls).toEqual([]);
  const custom = data.custom;
  expect(data.custom).toBe(custom);
  expect(data.nullable).toBeNull();
  expect(data.missing).toBeUndefined();
  expect(data.missing).toBeUndefined();
  expect(calls).toEqual(['custom', 'nullable', 'missing', '__proto__']);

  expect('name' in data).toBe(true);
  expect(Reflect.ownKeys(data)).toEqual(['name', 'custom', 'nullable']);
  expect(calls).toEqual([
    'custom',
    'nullable',
    'missing',
    '__proto__',
    undefined,
  ]);
  expect({ ...data }).toEqual({ name: 'pkg', custom: [1], nullable: null });
  expect(data.custom).toBe(custom);
  expect(calls).toEqual([
    'custom',
    'nullable',
    'missing',
    '__proto__',
    undefined,
    'name',
  ]);
});

it('preserves own properties, write order and descriptors when an object is frozen', () => {
  const source = { a: 1, b: 2, ['__proto__']: 3, toString: 'custom' };
  const { data } = trackedDescription(source);
  expect(data.toString).toBe('custom');
  expect(data.__proto__).toBe(Object.prototype);
  expect(Object.getPrototypeOf(data)).toBe(Object.prototype);
  delete data.a;
  data.a = 4;
  const symbol = Symbol('extra');
  Object.defineProperty(data, symbol, { value: 5 });
  Object.freeze(data);
  expect(Reflect.ownKeys(data)).toEqual(['b', 'toString', 'a', symbol]);
  expect(Object.getOwnPropertyDescriptor(data, 'b')).toEqual({
    value: 2,
    enumerable: true,
    writable: false,
    configurable: false,
  });
  expect(JSON.parse(JSON.stringify(data))).toEqual({
    b: 2,
    toString: 'custom',
    a: 4,
  });
  expect(source.a).toBe(1);
});

it('can overwrite or delete unread fields without loading their values', () => {
  const { data, calls } = trackedDescription({ replace: 1, remove: 2 });
  data.replace = 3;
  delete data.remove;
  expect({ ...data }).toEqual({ replace: 3 });
  expect(calls).toEqual([undefined]);
});

it('shows the snapshot when inspected, including any fields already changed', () => {
  const { data } = trackedDescription({ name: 'pkg', custom: [1] });
  (data.custom as number[]).push(2);
  expect(Reflect.ownKeys(data)).toEqual(['name', 'custom']);
  expect(inspect(data)).toBe(inspect({ name: 'pkg', custom: [1, 2] }));
  expect(Reflect.ownKeys(data)).toEqual(['name', 'custom']);
});
