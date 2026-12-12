import { describe, expect, it } from 'rstack/test';
import { createExtrasProxyController } from '../../src/util/extrasProxy';

interface MockTarget {
  knownField?: string;
  [key: string]: unknown;
}

function createMockSetup(initialNative: Record<string, unknown> = {}) {
  let version = Object.keys(initialNative).length > 0 ? 1 : 0;
  const nativeMap = new Map<string, { value: unknown; version: number }>();
  for (const [k, v] of Object.entries(initialNative)) {
    nativeMap.set(k, { value: structuredClone(v), version });
  }

  let syncedVersion: number | null = null;
  const syncedKeys = new Map<string, number>();

  const calls: string[] = [];

  const controller = createExtrasProxyController<MockTarget>({
    knownFields: new Set(['knownField']),
    syncKey(_target, key, ackOnly) {
      calls.push(`${ackOnly ? 'ack' : 'syncKey'}:${key}`);
      if (syncedVersion === version) {
        return null;
      }
      if (nativeMap.size === 0 && syncedKeys.size === 0) {
        syncedVersion = version;
        return null;
      }
      const entry = nativeMap.get(key);
      if (entry) {
        if (syncedKeys.get(key) === entry.version) {
          return null;
        }
        syncedKeys.set(key, entry.version);
        return ackOnly
          ? null
          : { removed: false, value: structuredClone(entry.value) };
      }
      if (syncedKeys.delete(key) && !ackOnly) {
        return { removed: true };
      }
      return null;
    },
    syncAll() {
      calls.push('syncAll');
      if (syncedVersion === version) {
        return null;
      }
      const removed: string[] = [];
      for (const k of syncedKeys.keys()) {
        if (!nativeMap.has(k)) {
          removed.push(k);
        }
      }
      const updatedKeys: string[] = [];
      const updatedValues: unknown[] = [];
      for (const [k, entry] of nativeMap.entries()) {
        if (syncedKeys.get(k) !== entry.version) {
          updatedKeys.push(k);
          updatedValues.push(structuredClone(entry.value));
        }
      }
      syncedVersion = version;
      syncedKeys.clear();
      for (const [k, entry] of nativeMap.entries()) {
        syncedKeys.set(k, entry.version);
      }
      if (removed.length === 0 && updatedKeys.length === 0) {
        return null;
      }
      return { removed, updatedKeys, updatedValues };
    },
    commit(_target, keys, values) {
      calls.push(`commit:${keys.join(',')}`);
      const wasInSync = syncedVersion === version;
      let nextVersion: number | null = null;
      const bump = () => {
        if (nextVersion === null) {
          version += 1;
          nextVersion = version;
        }
        return nextVersion;
      };
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        const raw = values[i];
        if (
          raw === undefined ||
          typeof raw === 'function' ||
          typeof raw === 'symbol'
        ) {
          if (nativeMap.delete(key)) {
            bump();
            syncedKeys.delete(key);
          }
          continue;
        }
        const existing = nativeMap.get(key);
        if (
          !existing ||
          JSON.stringify(existing.value) !== JSON.stringify(raw)
        ) {
          const v = bump();
          nativeMap.set(key, { value: structuredClone(raw), version: v });
          syncedKeys.set(key, v);
        }
      }
      if (wasInSync && nextVersion !== null) {
        syncedVersion = nextVersion;
      }
    },
  });

  const target: MockTarget = {};
  const proxy = controller.wrap(target);

  const nativeSet = (key: string, value: unknown) => {
    version += 1;
    nativeMap.set(key, { value: structuredClone(value), version });
  };
  const nativeDelete = (key: string) => {
    if (nativeMap.delete(key)) {
      version += 1;
    }
  };

  return {
    controller,
    target,
    proxy,
    nativeMap,
    nativeSet,
    nativeDelete,
    calls,
  };
}

describe('createExtrasProxyController', () => {
  it('lazily loads only accessed extra keys and preserves object identity', () => {
    const { proxy, target, calls } = createMockSetup({
      a: { nested: 1 },
      b: { nested: 2 },
      flag: false,
    });

    expect(Object.hasOwn(target, 'a')).toBe(false);
    expect(Object.hasOwn(target, 'b')).toBe(false);

    // Probing a missing key does not materialize a or b.
    expect(proxy.missing).toBeUndefined();
    expect(Object.hasOwn(target, 'a')).toBe(false);
    expect(Object.hasOwn(target, 'b')).toBe(false);

    // Boolean false value is distinguished from removal.
    expect(proxy.flag).toBe(false);
    expect(Object.hasOwn(target, 'flag')).toBe(true);

    // Reading a materializes only a, not b.
    const firstA = proxy.a;
    expect(firstA).toEqual({ nested: 1 });
    expect(Object.hasOwn(target, 'a')).toBe(true);
    expect(Object.hasOwn(target, 'b')).toBe(false);
    // Repeated read preserves exact JS object reference.
    expect(proxy.a).toBe(firstA);

    // Enumerating keys materializes remaining keys.
    expect(Object.keys(proxy).sort()).toEqual(['a', 'b', 'flag']);
    expect(proxy.b).toEqual({ nested: 2 });
    expect(calls).toContain('syncKey:a');
    expect(calls).toContain('syncAll');
  });

  it('acknowledges set and delete without clobbering JS writes or blocking future Rust updates', () => {
    const { proxy, target, nativeSet, calls } = createMockSetup({
      hashbang: '#!rust',
      other: 'untouched',
    });

    // Overwrite without ever reading hashbang first.
    proxy.hashbang = '#!js';
    expect(calls).toContain('ack:hashbang');
    expect(proxy.hashbang).toBe('#!js');
    expect(Object.hasOwn(target, 'other')).toBe(false);

    // Future Rust update with a newer version still propagates.
    nativeSet('hashbang', '#!rust-v2');
    expect(proxy.hashbang).toBe('#!rust-v2');

    // Deleting an unfetched Rust key keeps it deleted across reads and ownKeys.
    delete proxy.other;
    expect(proxy.other).toBeUndefined();
    expect('other' in proxy).toBe(false);
    expect(Object.keys(proxy)).toEqual(['hashbang']);
  });

  it('tracks single-key and multi-key dirty state and commits incrementally', () => {
    const { controller, proxy, target, nativeMap, calls } = createMockSetup({
      untouched: 'keep',
    });

    proxy.one = 1;
    controller.commit(target);
    expect(nativeMap.get('one')?.value).toBe(1);
    expect(nativeMap.get('untouched')?.value).toBe('keep');

    // Second commit with no dirty keys is a no-op.
    const callsBefore = calls.length;
    controller.commit(target);
    expect(calls.length).toBe(callsBefore);

    // Multi-key dirty upgrade, deletion, and non-serializable value removal.
    proxy.one = () => 'fn-kept-in-js';
    proxy.two = { x: 2 };
    delete proxy.untouched;
    controller.commit(target);

    expect(nativeMap.has('one')).toBe(false);
    expect(typeof proxy.one).toBe('function');
    expect(nativeMap.get('two')?.value).toEqual({ x: 2 });
    expect(nativeMap.has('untouched')).toBe(false);
  });

  it('handles re-entrant mutations during commit without losing dirty keys', () => {
    const { controller, proxy, target, nativeMap } = createMockSetup();

    Object.defineProperty(proxy, 'computed', {
      enumerable: true,
      configurable: true,
      get() {
        proxy.sideEffect = 'added-during-getter';
        return 'ok';
      },
    });

    controller.commit(target);
    expect(nativeMap.get('computed')?.value).toBe('ok');
    // sideEffect was marked dirty during commit and should still be pending.
    expect(nativeMap.has('sideEffect')).toBe(false);

    controller.commit(target);
    expect(nativeMap.get('sideEffect')?.value).toBe('added-during-getter');
  });

  it('skips knownFields during proxy sync and commit', () => {
    const { controller, proxy, target, calls } = createMockSetup({
      knownField: 'should-not-overwrite',
    });

    proxy.knownField = 'native-prop';
    expect(calls).toEqual([]);
    controller.commit(target);
    expect(calls).toEqual([]);
    expect(Object.keys(proxy)).toEqual(['knownField']);
    expect(proxy.knownField).toBe('native-prop');
  });

  it('syncs existing key before defineProperty preserves attributes', () => {
    const { proxy } = createMockSetup({ tag: 'initial' });

    Object.defineProperty(proxy, 'tag', { enumerable: false });
    const desc = Object.getOwnPropertyDescriptor(proxy, 'tag');
    expect(desc?.value).toBe('initial');
    expect(desc?.enumerable).toBe(false);
    expect(desc?.writable).toBe(true);
  });
});
