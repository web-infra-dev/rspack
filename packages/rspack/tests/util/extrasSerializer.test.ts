import { describe, expect, it } from 'rstack/test';
import {
  deserializeV8Buffer as browserDeserializeV8Buffer,
  serializeV8Buffer as browserSerializeV8Buffer,
} from '../../src/browser/v8Serializer';
import {
  decodeExtra,
  encodeExtras,
  isPlainJsonValue,
} from '../../src/util/extrasSerializer';

describe('extrasSerializer', () => {
  describe('isPlainJsonValue', () => {
    it('accepts lossless plain JSON primitives, arrays, and objects', () => {
      expect(isPlainJsonValue(null)).toBe(true);
      expect(isPlainJsonValue('hello')).toBe(true);
      expect(isPlainJsonValue(true)).toBe(true);
      expect(isPlainJsonValue(0)).toBe(true);
      expect(isPlainJsonValue(42.5)).toBe(true);
      expect(isPlainJsonValue([1, 'two', false, null, { a: 3 }])).toBe(true);
      expect(
        isPlainJsonValue(Object.assign(Object.create(null), { k: 'v' })),
      ).toBe(true);
    });

    it('rejects non-JSON, lossy, deep, and cyclic values', () => {
      class SubArray extends Array<number> {}
      const deep: Record<string, unknown> = {};
      let cur = deep;
      for (let i = 0; i < 20; i++) {
        const next: Record<string, unknown> = {};
        cur.next = next;
        cur = next;
      }
      const circular: Record<string, unknown> = {};
      circular.self = circular;

      expect(isPlainJsonValue(undefined)).toBe(false);
      expect(isPlainJsonValue(-0)).toBe(false);
      expect(isPlainJsonValue(Number.NaN)).toBe(false);
      expect(isPlainJsonValue(Number.POSITIVE_INFINITY)).toBe(false);
      expect(isPlainJsonValue(1n)).toBe(false);
      expect(isPlainJsonValue(new Set([1]))).toBe(false);
      expect(isPlainJsonValue(new Map([['a', 1]]))).toBe(false);
      expect(isPlainJsonValue(new Date())).toBe(false);
      expect(isPlainJsonValue(/abc/g)).toBe(false);
      expect(isPlainJsonValue(new Uint8Array([1]))).toBe(false);
      expect(isPlainJsonValue([1, , 3])).toBe(false);
      expect(isPlainJsonValue(new SubArray(1, 2))).toBe(false);
      expect(isPlainJsonValue({ a: undefined })).toBe(false);
      expect(isPlainJsonValue({ fn: () => 1 })).toBe(false);
      expect(isPlainJsonValue({ sym: Symbol('s') })).toBe(false);
      expect(isPlainJsonValue({ toJSON: () => 1 })).toBe(false);
      expect(isPlainJsonValue(deep)).toBe(false);
      expect(isPlainJsonValue(circular)).toBe(false);
    });
  });

  describe('encodeExtras and decodeExtra', () => {
    it('returns undefined when empty or all keys are skipped', () => {
      expect(encodeExtras({})).toBeUndefined();
      expect(
        encodeExtras(
          {
            assets: {},
            fileDependencies: new Set<string>(),
          },
          { skipKeys: new Set(['assets', 'fileDependencies']) },
        ),
      ).toBeUndefined();
    });

    it('routes plain JSON values to JSON and non-JSON cloneable JS values to v8.serialize Buffer', () => {
      const circular: Record<string, unknown> = { name: 'loop' };
      circular.self = circular;
      const date = new Date('2026-01-01T00:00:00.000Z');
      const bytes = new Uint8Array([1, 2, 3, 255]);
      const sparse = [1, , 3];

      const encoded = encodeExtras(
        {
          skipped: 'ignored',
          str: 'hello',
          num: 42,
          bool: true,
          nil: null,
          obj: { a: 1, nested: [true, 'x'] },
          nullProto: Object.assign(Object.create(null), { k: 'v' }),
          set: new Set(['a', 'b']),
          map: new Map([['k', 1]]),
          date,
          regex: /foo/gi,
          bytes,
          big: 9007199254740993n,
          nestedBig: { v: 7n },
          nestedUndef: { a: undefined },
          negZero: -0,
          sparse,
          nan: Number.NaN,
          inf: Number.POSITIVE_INFINITY,
          circular,
        },
        { skipKeys: new Set(['skipped']) },
      );

      expect(encoded).toBeDefined();
      expect(encoded!.keepKeys).toBeUndefined();
      expect(encoded!.keys).toEqual([
        'str',
        'num',
        'bool',
        'nil',
        'obj',
        'nullProto',
        'set',
        'map',
        'date',
        'regex',
        'bytes',
        'big',
        'nestedBig',
        'nestedUndef',
        'negZero',
        'sparse',
        'nan',
        'inf',
        'circular',
      ]);
      expect(
        encoded!.keys!.filter(
          (_, i) => encoded!.bufferValues![i] === undefined,
        ),
      ).toEqual(['str', 'num', 'bool', 'nil', 'obj', 'nullProto']);
      expect(
        encoded!.keys!.filter(
          (_, i) => encoded!.bufferValues![i] !== undefined,
        ),
      ).toEqual([
        'set',
        'map',
        'date',
        'regex',
        'bytes',
        'big',
        'nestedBig',
        'nestedUndef',
        'negZero',
        'sparse',
        'nan',
        'inf',
        'circular',
      ]);

      const decoded = new Map<string, unknown>();
      for (let i = 0; i < encoded!.keys!.length; i++) {
        decoded.set(
          encoded!.keys![i],
          decodeExtra(encoded!.bufferValues?.[i] ?? encoded!.jsonValues![i]),
        );
      }

      expect(decoded.get('str')).toBe('hello');
      expect(decoded.get('num')).toBe(42);
      expect(decoded.get('bool')).toBe(true);
      expect(decoded.get('nil')).toBeNull();
      expect(decoded.get('obj')).toEqual({ a: 1, nested: [true, 'x'] });
      expect(decoded.get('nullProto')).toEqual({ k: 'v' });
      expect(decoded.get('set')).toEqual(new Set(['a', 'b']));
      expect(decoded.get('map')).toEqual(new Map([['k', 1]]));
      expect(decoded.get('date')).toEqual(date);
      expect(decoded.get('regex')).toEqual(/foo/gi);
      expect(decoded.get('bytes')).toEqual(bytes);
      expect(decoded.get('big')).toBe(9007199254740993n);
      expect(decoded.get('nestedBig')).toEqual({ v: 7n });
      expect(Object.hasOwn(decoded.get('nestedUndef') as object, 'a')).toBe(
        true,
      );
      expect(
        (decoded.get('nestedUndef') as Record<string, unknown>).a,
      ).toBeUndefined();
      expect(Object.is(decoded.get('negZero'), -0)).toBe(true);
      expect(1 in (decoded.get('sparse') as unknown[])).toBe(false);
      expect(Number.isNaN(decoded.get('nan'))).toBe(true);
      expect(decoded.get('inf')).toBe(Number.POSITIVE_INFINITY);
      const restoredCircular = decoded.get('circular') as Record<
        string,
        unknown
      >;
      expect(restoredCircular.name).toBe('loop');
      expect(restoredCircular.self).toBe(restoredCircular);
    });

    it('skips top-level undefined/functions/symbols/uncloneable cycles and falls back to JSON for objects with functions', () => {
      class WithToJson {
        fn = () => 1;
        toJSON() {
          return { serialized: 'via-toJSON' };
        }
      }
      const badCircular: Record<string, unknown> = { fn: () => 1 };
      badCircular.self = badCircular;

      const encoded = encodeExtras({
        undef: undefined,
        fn: () => 'skip',
        sym: Symbol('skip'),
        withMethod: { keep: 'yes', fn: () => 1 },
        withToJson: new WithToJson(),
        badCircular,
      });

      expect(encoded).toBeDefined();
      expect(encoded!.bufferValues).toBeUndefined();
      expect(encoded!.keys).toEqual(['withMethod', 'withToJson']);
      expect(encoded!.jsonValues!.map((v) => decodeExtra(v))).toEqual([
        { keep: 'yes' },
        { serialized: 'via-toJSON' },
      ]);
    });

    it('encodes JSON only without V8 buffers when includeBuffers is false', () => {
      const circular: Record<string, unknown> = { name: 'loop' };
      circular.self = circular;
      const encoded = encodeExtras(
        {
          plain: { a: 1 },
          partialUndef: { a: 1, b: undefined },
          partialBigAndFn: { a: 1, id: 42n, fn: () => 1 },
          topBig: 42n,
          set: new Set(['a']),
          circular,
        },
        { includeBuffers: false },
      );

      expect(encoded).toBeDefined();
      expect(encoded!.bufferValues).toBeUndefined();
      expect(encoded!.keys).toEqual([
        'plain',
        'partialUndef',
        'partialBigAndFn',
        'set',
      ]);
      expect(encoded!.jsonValues!.map((v) => decodeExtra(v))).toEqual([
        { a: 1 },
        { a: 1 },
        { a: 1 },
        {},
      ]);
    });

    it('preserves key order and pairs JSON subsets with V8 buffers', () => {
      const circular: Record<string, unknown> = { name: 'loop' };
      circular.self = circular;
      const encoded = encodeExtras({
        first: 1,
        partialUndef: { keep: 'yes', missing: undefined },
        big: 42n,
        circular,
        last: 'tail',
      });

      expect(encoded).toBeDefined();
      expect(encoded!.keys).toEqual([
        'first',
        'partialUndef',
        'big',
        'circular',
        'last',
      ]);
      expect(encoded!.jsonValues).toEqual([
        '1',
        '{"keep":"yes"}',
        '',
        '',
        '"tail"',
      ]);
      expect(encoded!.bufferValues?.map((v) => v !== undefined)).toEqual([
        false,
        true,
        true,
        true,
        false,
      ]);
    });

    it('records untouched keys in keepKeys without invoking getters', () => {
      let getterCalls = 0;
      const source: Record<string, unknown> = {
        plain: 'value',
      };
      Object.defineProperty(source, 'untouched', {
        enumerable: true,
        configurable: true,
        get() {
          getterCalls++;
          return 'should-not-run';
        },
      });

      const encoded = encodeExtras(source, {
        isUntouchedKey: (_obj, key) => key === 'untouched',
      });

      expect(getterCalls).toBe(0);
      expect(encoded).toEqual({
        keepKeys: ['untouched'],
        keys: ['plain'],
        jsonValues: ['"value"'],
        bufferValues: undefined,
      });
    });

    it('returns undefined from decodeExtra for nullish values and browser v8 stub', () => {
      expect(decodeExtra(null)).toBeUndefined();
      expect(decodeExtra(undefined)).toBeUndefined();
      expect(browserSerializeV8Buffer(new Set([1]))).toBeUndefined();
      expect(
        browserDeserializeV8Buffer(new Uint8Array([1, 2, 3])),
      ).toBeUndefined();
    });
  });
});
