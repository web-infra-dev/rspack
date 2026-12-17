import type binding from '@rspack/binding';
import { describe, expect, it } from 'rstack/test';
import { encodeBuildInfoExtras, hydrateBuildInfo } from '../../src/BuildInfo';
import { deserializeExtraBuffer } from '../../src/util/extrasSerializer';

describe('encodeBuildInfoExtras', () => {
  it('returns undefined when only known fields exist', () => {
    expect(
      encodeBuildInfoExtras({
        assets: {},
        fileDependencies: new Set<string>(),
        contextDependencies: new Set<string>(),
        missingDependencies: new Set<string>(),
        buildDependencies: new Set<string>(),
      }),
    ).toBeUndefined();
  });

  it('routes plain JSON values to JSON and non-JSON cloneable JS values to v8.serialize Buffer', () => {
    const circular: Record<string, unknown> = { name: 'loop' };
    circular.self = circular;
    const date = new Date('2026-01-01T00:00:00.000Z');
    const bytes = new Uint8Array([1, 2, 3, 255]);
    const sparse = [1, , 3];

    const encoded = encodeBuildInfoExtras({
      assets: {},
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
    });

    expect(encoded).toBeDefined();
    expect(encoded!.jsonKeys).toEqual([
      'str',
      'num',
      'bool',
      'nil',
      'obj',
      'nullProto',
    ]);
    expect(encoded!.bufferKeys).toEqual([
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
    for (let i = 0; i < encoded!.jsonKeys!.length; i++) {
      decoded.set(encoded!.jsonKeys![i], JSON.parse(encoded!.jsonValues![i]));
    }
    for (let i = 0; i < encoded!.bufferKeys!.length; i++) {
      decoded.set(
        encoded!.bufferKeys![i],
        deserializeExtraBuffer(encoded!.bufferValues![i]),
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
    expect(Object.hasOwn(decoded.get('nestedUndef') as object, 'a')).toBe(true);
    expect(
      (decoded.get('nestedUndef') as Record<string, unknown>).a,
    ).toBeUndefined();
    expect(Object.is(decoded.get('negZero'), -0)).toBe(true);
    expect(1 in (decoded.get('sparse') as unknown[])).toBe(false);
    expect(Number.isNaN(decoded.get('nan'))).toBe(true);
    expect(decoded.get('inf')).toBe(Number.POSITIVE_INFINITY);
    const restoredCircular = decoded.get('circular') as Record<string, unknown>;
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

    const encoded = encodeBuildInfoExtras({
      undef: undefined,
      fn: () => 'skip',
      sym: Symbol('skip'),
      withMethod: { keep: 'yes', fn: () => 1 },
      withToJson: new WithToJson(),
      badCircular,
    });

    expect(encoded).toBeDefined();
    expect(encoded!.bufferKeys).toBeUndefined();
    expect(encoded!.bufferValues).toBeUndefined();
    expect(encoded!.jsonKeys).toEqual(['withMethod', 'withToJson']);
    expect(encoded!.jsonValues!.map((v) => JSON.parse(v))).toEqual([
      { keep: 'yes' },
      { serialized: 'via-toJSON' },
    ]);
  });

  it('tracks untouched lazy extras via keepKeys and handles overwrite and full deletion', () => {
    const rawTarget = {} as Record<string, unknown>;
    const hydrated = hydrateBuildInfo(
      rawTarget as binding.BuildInfo,
      undefined,
      ['untouched', 'overwritten', 'deleted'],
    ) as Record<string, unknown>;

    expect(Object.keys(hydrated)).toEqual([
      'untouched',
      'overwritten',
      'deleted',
    ]);
    // Overwriting triggers lazy setter without calling Rust getter.
    hydrated.overwritten = 'updated';
    delete hydrated.deleted;

    const encoded = encodeBuildInfoExtras(hydrated);
    expect(encoded).toEqual({
      keepKeys: ['untouched'],
      bufferKeys: undefined,
      bufferValues: undefined,
      jsonKeys: ['overwritten'],
      jsonValues: ['"updated"'],
    });

    // Deleting every custom key returns undefined; commitCustomFieldsToRust still invokes
    // buildInfoCommitExtras with empty args so Rust clears any previously stored extras.
    delete hydrated.untouched;
    delete hydrated.overwritten;
    expect(encodeBuildInfoExtras(hydrated)).toBeUndefined();
  });

  it('hydrates inlineJson eagerly alongside lazy extraKeys and handles __proto__ safely', () => {
    const rawTarget = {} as Record<string, unknown>;
    const hydrated = hydrateBuildInfo(
      rawTarget as binding.BuildInfo,
      '{"small":"ok","__proto__":{"polluted":true}}',
      ['lazyBig'],
    ) as Record<string, unknown>;

    expect(hydrated.small).toBe('ok');
    expect(Object.hasOwn(hydrated, '__proto__')).toBe(true);
    expect(hydrated.__proto__).toEqual({ polluted: true });
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(Object.keys(hydrated)).toEqual(['small', '__proto__', 'lazyBig']);

    const encoded = encodeBuildInfoExtras(hydrated);
    expect(encoded?.keepKeys).toEqual(['lazyBig']);
    expect(encoded?.jsonKeys).toEqual(['small', '__proto__']);
  });
});
