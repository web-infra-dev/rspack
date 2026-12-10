import { Console } from 'node:console';
import { PassThrough } from 'node:stream';
import { expect, it } from 'rstack/test';
import { createDescriptionFileData } from '../../src/util/createDescriptionFileData';

const fields: Record<string, unknown> = { name: 'pkg', version: '1.0.0' };

function description() {
  const reads: (string | undefined)[] = [];
  function read(): string[];
  function read(key: string): unknown;
  function read(key?: string): unknown {
    reads.push(key);
    if (key === undefined) return Object.keys(fields);
    return Object.hasOwn(fields, key) ? fields[key] : undefined;
  }
  return { data: createDescriptionFileData(read), reads };
}

function print(method: 'log' | 'dir', value: unknown): string {
  const output = new PassThrough();
  new Console(output)[method](value);
  return output.read().toString().trimEnd();
}

it.each(['dir', 'log'] as const)(
  'console.%s prints fresh and enumerated package data',
  (method) => {
    const expected = print(method, fields);
    for (const enumerate of [false, true]) {
      const { data, reads } = description();
      if (enumerate) expect(Reflect.ownKeys(data)).toEqual(Object.keys(fields));
      expect(reads).toEqual(enumerate ? [undefined] : []);
      expect(print(method, data)).toContain(expected);
      expect(reads).toEqual([undefined, 'name', 'version']);
    }
  },
);

it('preserves ordinary type tag reads and user-defined tags', () => {
  const { data, reads } = description();
  expect(Object.prototype.toString.call(data)).toBe('[object Object]');
  expect(Symbol.toStringTag in data).toBe(false);
  expect(
    Object.getOwnPropertyDescriptor(data, Symbol.toStringTag),
  ).toBeUndefined();
  expect(reads).not.toContain('name');
  expect(reads).not.toContain('version');

  const tag = { value: 'Package' };
  Object.defineProperty(data, Symbol.toStringTag, tag);
  const plain = Object.defineProperty({ ...fields }, Symbol.toStringTag, tag);
  expect(Reflect.ownKeys(data)).toEqual(Reflect.ownKeys(plain));
  expect(print('dir', data)).toContain(print('dir', plain));
});
