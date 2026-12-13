import { describe, expect, it } from 'rstack/test';
import { createExtrasProxyController } from '../../src/util/extrasProxy';

interface MockTarget {
  knownField?: string;
  [key: string]: unknown;
}

function createMockSetup(
  initialNative: Record<string, unknown> = {},
  options: { withEpoch?: boolean; trackDirty?: boolean } = {},
) {
  let globalEpoch = 1;
  let version = Object.keys(initialNative).length > 0 ? 1 : 0;
  const nativeMap = new Map<string, { value: unknown; version: number }>();
  for (const [k, v] of Object.entries(initialNative)) {
    nativeMap.set(k, { value: structuredClone(v), version });
  }

  let syncedVersion: number | null = null;
  const syncedKeys = new Map<string, number>();

  const calls: string[] = [];

  const tryMarkInSync = (): boolean => {
    if (syncedKeys.size !== nativeMap.size) {
      syncedVersion = null;
      return false;
    }
    for (const [k, entry] of nativeMap.entries()) {
      if (syncedKeys.get(k) !== entry.version) {
        syncedVersion = null;
        return false;
      }
    }
    syncedVersion = version;
    return true;
  };

  const controller = createExtrasProxyController<MockTarget>({
    knownFields: new Set(['knownField']),
    ...(options.withEpoch ? { getEpoch: () => globalEpoch } : {}),
    syncKey(_target, key, ackOnly) {
      calls.push(`${ackOnly ? 'ack' : 'syncKey'}:${key}`);
      if (syncedVersion === version) {
        return true;
      }
      if (nativeMap.size === 0 && syncedKeys.size === 0) {
        syncedVersion = version;
        return true;
      }
      const entry = nativeMap.get(key);
      if (entry) {
        if (syncedKeys.get(key) === entry.version) {
          return tryMarkInSync();
        }
        syncedKeys.set(key, entry.version);
        const inSync = tryMarkInSync();
        return ackOnly
          ? inSync
          : { removed: false, value: structuredClone(entry.value), inSync };
      }
      if (syncedKeys.delete(key)) {
        const inSync = tryMarkInSync();
        return ackOnly ? inSync : { removed: true, inSync };
      }
      return tryMarkInSync();
    },
    syncAll() {
      calls.push('syncAll');
      if (syncedVersion === version) {
        return true;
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
        return true;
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
          globalEpoch += 1;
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
      } else if (!wasInSync) {
        tryMarkInSync();
      }
      return syncedVersion === version ? globalEpoch : 0;
    },
  });

  const target: MockTarget = {};
  const proxy = controller.wrap(target, options.trackDirty ?? true);

  const nativeSet = (key: string, value: unknown) => {
    version += 1;
    globalEpoch += 1;
    nativeMap.set(key, { value: structuredClone(value), version });
  };
  const nativeDelete = (key: string) => {
    if (nativeMap.delete(key)) {
      version += 1;
      globalEpoch += 1;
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

  it('skips redundant bridge sync calls once converged within the same epoch turn', async () => {
    const { proxy, nativeSet, calls } = createMockSetup(
      { hashbang: '#!/usr/bin/env node', directives: ['use client'] },
      { withEpoch: true, trackDirty: false },
    );

    expect(proxy.hashbang).toBe('#!/usr/bin/env node');
    expect(proxy.directives).toEqual(['use client']);
    // Reading both existing keys converged inSync = true.
    expect(calls).toEqual(['syncKey:hashbang', 'syncKey:directives']);

    // Repeated reads, missing keys, writes, and Object.keys all stay in JS.
    for (let i = 0; i < 5; i++) {
      expect(proxy.hashbang).toBe('#!/usr/bin/env node');
      expect(proxy.directives).toEqual(['use client']);
      expect(proxy.missing).toBeUndefined();
    }
    proxy.jsOnly = 123;
    expect(Object.keys(proxy).sort()).toEqual([
      'directives',
      'hashbang',
      'jsOnly',
    ]);
    expect(calls).toEqual(['syncKey:hashbang', 'syncKey:directives']);

    // Across a microtask with no native mutation, epoch is still unchanged.
    await Promise.resolve();
    expect(proxy.hashbang).toBe('#!/usr/bin/env node');
    expect(calls).toEqual(['syncKey:hashbang', 'syncKey:directives']);

    // Once native mutates and a new microtask starts, changes propagate.
    nativeSet('hashbang', '#!/usr/bin/env bun');
    await Promise.resolve();
    expect(proxy.hashbang).toBe('#!/usr/bin/env bun');
    expect(calls).toEqual([
      'syncKey:hashbang',
      'syncKey:directives',
      'syncKey:hashbang',
    ]);
  });

  it('supports syncOnly proxies (trackDirty = false) with fallback full commit', () => {
    const { controller, proxy, nativeMap, calls } = createMockSetup(
      {},
      { withEpoch: true, trackDirty: false },
    );

    proxy.a = 'alpha';
    proxy.b = { nested: 1 };
    // Reading an object property on a syncOnly proxy should not mark dirty.
    expect(proxy.b).toEqual({ nested: 1 });
    // Calling commit directly on the proxy falls back to scanning own extra keys.
    controller.commit(proxy);
    expect(nativeMap.get('a')?.value).toBe('alpha');
    expect(nativeMap.get('b')?.value).toEqual({ nested: 1 });
    expect(calls.some((c) => c.startsWith('commit:'))).toBe(true);
  });

  it('handles string -> array -> Set dirty key transitions and unmarkDirty', () => {
    const { controller, proxy, target, nativeMap, nativeSet } = createMockSetup(
      {},
      { withEpoch: false, trackDirty: true },
    );

    // Grow past DIRTY_ARRAY_TO_SET_THRESHOLD (16) to exercise array and Set tiers.
    for (let i = 0; i < 20; i++) {
      proxy[`k${i}`] = i;
    }
    // Overwrite one key from native to exercise unmarkDirty on Set tier.
    nativeSet('k5', 'from-rust');
    expect(proxy.k5).toBe('from-rust');

    controller.commit(target);
    expect(nativeMap.get('k0')?.value).toBe(0);
    expect(nativeMap.get('k5')?.value).toBe('from-rust');
    expect(nativeMap.get('k19')?.value).toBe(19);
    expect(nativeMap.size).toBe(20);

    // Array tier shrink back to string / empty via unmarkDirty.
    proxy.x = 1;
    proxy.y = 2;
    proxy.z = 3;
    nativeSet('y', 'rust-y');
    expect(proxy.y).toBe('rust-y');
    nativeSet('z', 'rust-z');
    expect(proxy.z).toBe('rust-z');
    controller.commit(target);
    expect(nativeMap.get('x')?.value).toBe(1);
    expect(nativeMap.get('y')?.value).toBe('rust-y');
    expect(nativeMap.get('z')?.value).toBe('rust-z');
  });

  it('applies batched ExtrasDelta returned from syncKey and respects frozen/non-writable targets', () => {
    const calls: string[] = [];
    let epoch = 1;
    const controller = createExtrasProxyController<MockTarget>({
      knownFields: new Set(['knownField']),
      getEpoch: () => epoch,
      syncKey(_target, key, ackOnly) {
        calls.push(`${ackOnly ? 'ack' : 'syncKey'}:${key}`);
        if (ackOnly) {
          return true;
        }
        return {
          removed: [],
          updatedKeys: ['hashbang', 'directives', '__proto__'],
          updatedValues: ['#!/usr/bin/env node', ['"use client"'], 'safe'],
        };
      },
      syncAll() {
        calls.push('syncAll');
        return true;
      },
      commit() {},
    });

    const target: MockTarget = {};
    const proxy = controller.wrap(target, false);

    // First read batches all small-store keys in one bridge call.
    expect(proxy.hashbang).toBe('#!/usr/bin/env node');
    expect(proxy.directives).toEqual(['"use client"']);
    expect('hashbang' in proxy).toBe(true);
    expect('missing' in proxy).toBe(false);
    expect(Object.getOwnPropertyDescriptor(target, '__proto__')?.value).toBe(
      'safe',
    );
    expect(Object.getPrototypeOf(target)).toBe(Object.prototype);
    expect(calls).toEqual(['syncKey:hashbang']);

    // Non-writable / non-configurable properties and preventExtensions fall back cleanly.
    Object.defineProperty(proxy, 'readonly', {
      value: 1,
      writable: false,
      enumerable: true,
      configurable: false,
    });
    expect(Reflect.set(proxy, 'readonly', 2)).toBe(false);
    expect(proxy.readonly).toBe(1);
    expect(Reflect.deleteProperty(proxy, 'readonly')).toBe(false);
    expect(proxy.readonly).toBe(1);

    Object.preventExtensions(proxy);
    expect(Reflect.set(proxy, 'extraAfterFreeze', 3)).toBe(false);
    expect(Object.hasOwn(target, 'extraAfterFreeze')).toBe(false);
    epoch += 1;
  });

  it('handles remove-only ExtrasDelta with omitted updatedKeys', () => {
    let removedOnNative = false;
    const controller = createExtrasProxyController<MockTarget>({
      knownFields: new Set(['knownField']),
      syncKey() {
        return removedOnNative ? { removed: ['stale'] } : true;
      },
      syncAll() {
        return removedOnNative ? { removed: ['stale'] } : true;
      },
      commit() {},
    });

    const target: MockTarget = { stale: 'old', keep: 'ok' };
    const proxy = controller.wrap(target, false);
    removedOnNative = true;

    expect(proxy.stale).toBeUndefined();
    expect('stale' in proxy).toBe(false);
    expect(proxy.keep).toBe('ok');
  });

  it('keeps mutable object values and getters tracked across commits until replaced, deleted, or overwritten by native', () => {
    const { controller, proxy, target, nativeMap, nativeSet, calls } =
      createMockSetup();

    const meta = { status: 'pitch' };
    proxy.custom = meta;
    controller.commit(proxy);
    expect(nativeMap.get('custom')?.value).toEqual({ status: 'pitch' });

    // Mutate via the saved JS reference without touching the Proxy again.
    meta.status = 'normal';
    controller.commit(proxy);
    expect(nativeMap.get('custom')?.value).toEqual({ status: 'normal' });

    // Replacing with a primitive stops tracking after it is committed.
    proxy.custom = 'done';
    controller.commit(proxy);
    expect(nativeMap.get('custom')?.value).toBe('done');
    const callsAfterPrimitive = calls.length;
    controller.commit(proxy);
    expect(calls.length).toBe(callsAfterPrimitive);

    // Deleting a tracked object key stops tracking after removal is committed.
    proxy.removable = { count: 1 };
    controller.commit(proxy);
    delete proxy.removable;
    controller.commit(proxy);
    expect(nativeMap.has('removable')).toBe(false);
    const callsAfterDelete = calls.length;
    controller.commit(proxy);
    expect(calls.length).toBe(callsAfterDelete);

    // Native overwrite without a prior JS read/syncAll must not be clobbered on commit.
    proxy.shared = { v: 1 };
    controller.commit(proxy);
    nativeSet('shared', { v: 2 });
    const callsAfterNativeOverwrite = calls.length;
    controller.commit(proxy);
    expect(calls.slice(callsAfterNativeOverwrite)).toEqual(['syncKey:shared']);
    expect(nativeMap.get('shared')?.value).toEqual({ v: 2 });
    expect(proxy.shared).toEqual({ v: 2 });

    // Getter properties remain tracked across commits as well.
    let dynamicValue = 'pitch';
    Object.defineProperty(proxy, 'computed', {
      enumerable: true,
      configurable: true,
      get() {
        return dynamicValue;
      },
    });
    controller.commit(proxy);
    expect(nativeMap.get('computed')?.value).toBe('pitch');
    dynamicValue = 'normal';
    controller.commit(proxy);
    expect(nativeMap.get('computed')?.value).toBe('normal');
  });

  it('preserves re-entrant mutations to already-read keys and restores dirty keys on commit failure', () => {
    const { controller, proxy, nativeMap } = createMockSetup();

    proxy.a = 1;
    Object.defineProperty(proxy, 'computed', {
      enumerable: true,
      configurable: true,
      get() {
        proxy.a = 2;
        return 'ok';
      },
    });

    controller.commit(proxy);
    expect(nativeMap.get('a')?.value).toBe(1);
    expect(nativeMap.get('computed')?.value).toBe('ok');

    // Re-entrant mutation to already-read `a` must be captured by the next commit.
    controller.commit(proxy);
    expect(nativeMap.get('a')?.value).toBe(2);

    // Throwing during commit must restore the current batch (plus any re-entrant keys).
    let shouldFail = true;
    const committed: Array<{ keys: string[]; values: unknown[] }> = [];
    const retryController = createExtrasProxyController<MockTarget>({
      knownFields: new Set(['knownField']),
      syncKey: () => true,
      syncAll: () => true,
      commit(_target, keys, values) {
        if (shouldFail) {
          throw new Error('commit failed');
        }
        committed.push({ keys: [...keys], values: [...values] });
      },
    });
    const retryProxy = retryController.wrap<MockTarget>({}, true);
    retryProxy.first = 'v1';
    Object.defineProperty(retryProxy, 'trigger', {
      enumerable: true,
      configurable: true,
      get() {
        retryProxy.reentrant = 'r1';
        return 't1';
      },
    });

    expect(() => retryController.commit(retryProxy)).toThrow('commit failed');
    shouldFail = false;
    retryController.commit(retryProxy);
    expect(committed).toEqual([
      {
        keys: ['reentrant', 'first', 'trigger'],
        values: ['r1', 'v1', 't1'],
      },
    ]);
  });

  it('handles native updates cleanly on frozen, sealed, and non-extensible proxies', async () => {
    // 1. Frozen proxy: native updates/additions/deletions must not throw TypeError.
    const frozenSetup = createMockSetup({ a: 'initial' }, { withEpoch: true });
    expect(frozenSetup.proxy.a).toBe('initial');
    Object.freeze(frozenSetup.proxy);

    frozenSetup.nativeSet('a', 'updated');
    frozenSetup.nativeSet('added', 'should-not-throw');
    await Promise.resolve();

    expect(() => frozenSetup.proxy.a).not.toThrow();
    expect(frozenSetup.proxy.a).toBe('initial');
    expect(() => frozenSetup.proxy.added).not.toThrow();
    expect(frozenSetup.proxy.added).toBeUndefined();
    expect('added' in frozenSetup.proxy).toBe(false);
    expect(Object.keys(frozenSetup.proxy)).toEqual(['a']);

    frozenSetup.nativeDelete('a');
    await Promise.resolve();
    expect(() => frozenSetup.proxy.a).not.toThrow();
    expect(frozenSetup.proxy.a).toBe('initial');

    // 2. Sealed proxy: existing writable property still syncs; new key is ignored without throwing.
    const sealedSetup = createMockSetup({ a: 'v1' }, { withEpoch: true });
    expect(sealedSetup.proxy.a).toBe('v1');
    Object.seal(sealedSetup.proxy);

    sealedSetup.nativeSet('a', 'v2');
    sealedSetup.nativeSet('added', 'ignored');
    await Promise.resolve();

    expect(sealedSetup.proxy.a).toBe('v2');
    expect(sealedSetup.proxy.added).toBeUndefined();
    expect('added' in sealedSetup.proxy).toBe(false);

    // 3. Non-extensible proxy: new Rust keys via syncAll/syncKey do not throw.
    const nonExtSetup = createMockSetup({ a: 'v1' }, { withEpoch: true });
    expect(nonExtSetup.proxy.a).toBe('v1');
    Object.preventExtensions(nonExtSetup.proxy);

    nonExtSetup.nativeSet('a', 'v2');
    nonExtSetup.nativeSet('added', 'ignored');
    await Promise.resolve();

    expect(nonExtSetup.proxy.a).toBe('v2');
    expect(Object.keys(nonExtSetup.proxy)).toEqual(['a']);
  });

  it('prevents passively tracked objects from overwriting newer native updates or removals on commit', () => {
    // 1. With epoch tracking enabled: no extra syncKey when native did not change,
    //    and immediate native-version check even in the same microtask when native changed.
    const epochSetup = createMockSetup({}, { withEpoch: true });
    const meta = { n: 1 };
    epochSetup.proxy.meta = meta;
    epochSetup.controller.commit(epochSetup.proxy);

    // Same epoch: in-place mutation commits without calling syncKey.
    meta.n = 2;
    const callsBeforeUnchangedEpoch = epochSetup.calls.length;
    epochSetup.controller.commit(epochSetup.proxy);
    expect(epochSetup.nativeMap.get('meta')?.value).toEqual({ n: 2 });
    expect(epochSetup.calls.slice(callsBeforeUnchangedEpoch)).toEqual([
      'commit:meta',
    ]);

    // Native updates `meta` in the same microtask: commit must sync and NOT clobber.
    epochSetup.nativeSet('meta', { n: 99 });
    const callsBeforeNativeUpdate = epochSetup.calls.length;
    epochSetup.controller.commit(epochSetup.proxy);
    expect(epochSetup.nativeMap.get('meta')?.value).toEqual({ n: 99 });
    expect(epochSetup.proxy.meta).toEqual({ n: 99 });
    expect(epochSetup.calls.slice(callsBeforeNativeUpdate)).toEqual([
      'syncKey:meta',
    ]);

    // Native deletes a passively tracked object: commit must NOT resurrect it.
    epochSetup.proxy.ephemeral = { alive: true };
    epochSetup.controller.commit(epochSetup.proxy);
    epochSetup.nativeDelete('ephemeral');
    epochSetup.controller.commit(epochSetup.proxy);
    expect(epochSetup.nativeMap.has('ephemeral')).toBe(false);
    expect('ephemeral' in epochSetup.proxy).toBe(false);

    // 2. Object exposed via `get` (read from native): unrelated native update keeps
    //    tracking JS in-place mutation, while explicit JS write supersedes native.
    const readSetup = createMockSetup({ doc: { count: 1 } });
    const doc = readSetup.proxy.doc as { count: number };
    doc.count = 2;
    readSetup.nativeSet('other', 'from-native');
    readSetup.controller.commit(readSetup.proxy);
    expect(readSetup.nativeMap.get('doc')?.value).toEqual({ count: 2 });
    expect(readSetup.nativeMap.get('other')?.value).toBe('from-native');

    // Explicit JS write after native update still wins on commit.
    readSetup.nativeSet('doc', { count: 10 });
    readSetup.proxy.doc = { count: 20 };
    readSetup.controller.commit(readSetup.proxy);
    expect(readSetup.nativeMap.get('doc')?.value).toEqual({ count: 20 });

    // 3. Multiple tracked keys (array storage): native updating key 1 must not skip key 3.
    const multiSetup = createMockSetup();
    multiSetup.proxy.k1 = { v: 1 };
    multiSetup.proxy.k2 = { v: 2 };
    multiSetup.proxy.k3 = { v: 3 };
    multiSetup.controller.commit(multiSetup.proxy);
    multiSetup.nativeSet('k1', { v: 10 });
    multiSetup.nativeSet('k3', { v: 30 });
    multiSetup.controller.commit(multiSetup.proxy);
    expect(multiSetup.nativeMap.get('k1')?.value).toEqual({ v: 10 });
    expect(multiSetup.nativeMap.get('k2')?.value).toEqual({ v: 2 });
    expect(multiSetup.nativeMap.get('k3')?.value).toEqual({ v: 30 });

    // 4. Frozen proxy with passively tracked object: native update still must not be clobbered.
    const frozenSetup = createMockSetup({}, { withEpoch: true });
    frozenSetup.proxy.locked = { v: 1 };
    frozenSetup.controller.commit(frozenSetup.proxy);
    Object.freeze(frozenSetup.proxy);
    frozenSetup.nativeSet('locked', { v: 2 });
    frozenSetup.controller.commit(frozenSetup.proxy);
    expect(frozenSetup.nativeMap.get('locked')?.value).toEqual({ v: 2 });
  });
});
