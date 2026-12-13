export interface ExtraKeySyncResult {
  removed: boolean;
  value?: unknown;
  inSync?: boolean;
}

export interface ExtrasDelta {
  removed?: string[];
  updatedKeys?: string[];
  updatedValues?: unknown[];
}

export interface ExtrasBridge<T extends object> {
  /** Known string keys belonging to the native wrapper (never synced as extras). */
  knownFields: ReadonlySet<string>;
  /**
   * Optional monotonic global version watermark from native storage.
   * Cached for the current JS microtask turn so fully-synced wrappers can skip
   * redundant N-API checks until native extras advance.
   */
  getEpoch?: () => number;
  /**
   * Lazily sync a single key from Rust, or only acknowledge its current Rust
   * version when `ackOnly` is true.
   * Returns a boolean (`inSync`) when no JS property mutation is needed,
   * `{ removed, value, inSync }` for a single-key update/removal, or an
   * `ExtrasDelta` when a small store batches all remaining updates at once.
   */
  syncKey(
    target: T,
    key: string,
    ackOnly: boolean,
  ): boolean | ExtraKeySyncResult | ExtrasDelta;
  /**
   * Sync all remaining out-of-date extra keys from Rust.
   * Returns `true` when already in sync, `false` when unavailable/detached, or
   * an `ExtrasDelta` (which implies the wrapper is now in sync).
   */
  syncAll(target: T): boolean | ExtrasDelta;
  /**
   * Commit dirty extras to Rust (`undefined` values represent removals).
   * May return the current global epoch when the wrapper remains in sync.
   */
  commit(target: T, keys: string[], values: unknown[]): number | void;
}

export interface ExtrasProxyController<T extends object> {
  wrap<P extends T = T>(target: T, trackDirty?: boolean): P;
  unwrap(value: unknown): T;
  getTarget(value: unknown): T | undefined;
  syncAll(target: T): void;
  commit(value: T): void;
  invalidateEpoch(): void;
}

const DIRTY_ARRAY_TO_SET_THRESHOLD = 16;

type DirtyKeys = string | string[] | Set<string>;

/**
 * Creates a reusable Proxy controller for native-backed JS objects with
 * extensible `Record<string, any>` extra fields (e.g. `BuildInfo`, `AssetInfo`).
 *
 * Uses shared `ProxyHandler` instances across all wrappers, microtask-cached
 * global epoch skipping for already-synced targets, optional dirty tracking
 * (`syncOnlyHandler` when commits are disabled), and compact three-tier dirty
 * key storage (`string | string[] | Set<string>`) to minimize V8 heap overhead.
 */
export const createExtrasProxyController = <T extends object>(
  bridge: ExtrasBridge<T>,
): ExtrasProxyController<T> => {
  const { knownFields, getEpoch } = bridge;
  const trackedProxyToTarget = new WeakMap<object, T>();
  const untrackedProxyToTarget = new WeakMap<object, T>();
  const dirtyKeysByTarget = new WeakMap<T, DirtyKeys>();
  const trackedKeysByTarget = new WeakMap<T, DirtyKeys>();
  const syncedEpochByTarget = new WeakMap<T, number>();

  let cachedEpoch = 0;
  let epochResetScheduled = false;
  let useDirectSet = true;
  let hasAnyDirty = false;
  let hasAnyTracked = false;
  const resetCachedEpoch = () => {
    cachedEpoch = 0;
    epochResetScheduled = false;
  };
  const invalidateEpoch = () => {
    cachedEpoch = 0;
  };
  const getCurrentEpoch = (): number => {
    if (cachedEpoch === 0 && getEpoch !== undefined) {
      cachedEpoch = getEpoch();
      if (cachedEpoch !== 0 && !epochResetScheduled) {
        epochResetScheduled = true;
        queueMicrotask(resetCachedEpoch);
      }
    }
    return cachedEpoch;
  };

  const isExtraKey = (prop: PropertyKey): prop is string =>
    typeof prop === 'string' && !knownFields.has(prop);

  const getTarget = (value: unknown): T | undefined =>
    trackedProxyToTarget.get(value as object) ??
    untrackedProxyToTarget.get(value as object);

  const unwrap = (value: unknown): T => {
    const target = getTarget(value);
    return target !== undefined ? target : (value as T);
  };

  const addKey = (map: WeakMap<T, DirtyKeys>, target: T, key: string) => {
    const existing = map.get(target);
    if (existing === undefined) {
      map.set(target, key);
    } else if (typeof existing === 'string') {
      if (existing !== key) {
        map.set(target, [existing, key]);
      }
    } else if (Array.isArray(existing)) {
      if (!existing.includes(key)) {
        if (existing.length >= DIRTY_ARRAY_TO_SET_THRESHOLD) {
          const set = new Set(existing);
          set.add(key);
          map.set(target, set);
        } else {
          existing.push(key);
        }
      }
    } else {
      existing.add(key);
    }
  };

  const hasKey = (
    map: WeakMap<T, DirtyKeys>,
    target: T,
    key: string,
  ): boolean => {
    const existing = map.get(target);
    if (existing === undefined) {
      return false;
    }
    if (typeof existing === 'string') {
      return existing === key;
    }
    return Array.isArray(existing) ? existing.includes(key) : existing.has(key);
  };

  const removeKey = (map: WeakMap<T, DirtyKeys>, target: T, key: string) => {
    const existing = map.get(target);
    if (existing === undefined) {
      return;
    }
    if (typeof existing === 'string') {
      if (existing === key) {
        map.delete(target);
      }
      return;
    }
    if (Array.isArray(existing)) {
      const idx = existing.indexOf(key);
      if (idx !== -1) {
        if (existing.length === 1) {
          map.delete(target);
        } else if (existing.length === 2) {
          map.set(target, existing[1 - idx]);
        } else {
          existing[idx] = existing[existing.length - 1];
          existing.pop();
        }
      }
      return;
    }
    existing.delete(key);
    if (existing.size === 0) {
      map.delete(target);
    }
  };

  const markDirty = (target: T, key: string) => {
    hasAnyDirty = true;
    addKey(dirtyKeysByTarget, target, key);
    if (hasAnyTracked) {
      removeKey(trackedKeysByTarget, target, key);
    }
  };

  const markTracked = (target: T, key: string) => {
    if (hasAnyDirty && hasKey(dirtyKeysByTarget, target, key)) {
      return;
    }
    hasAnyTracked = true;
    addKey(trackedKeysByTarget, target, key);
  };

  const unmarkDirty = (target: T, key: string) => {
    if (hasAnyDirty) {
      removeKey(dirtyKeysByTarget, target, key);
    }
  };

  const unmarkTracked = (target: T, key: string) => {
    if (hasAnyTracked) {
      removeKey(trackedKeysByTarget, target, key);
    }
  };

  const setExtraProperty = (
    target: T,
    key: string,
    value: unknown,
  ): boolean => {
    if (useDirectSet && key !== '__proto__') {
      (target as Record<string, unknown>)[key] = value;
      return true;
    }
    if (
      Reflect.defineProperty(target, key, {
        value,
        writable: true,
        enumerable: true,
        configurable: true,
      })
    ) {
      return true;
    }
    // Support updating existing writable properties on sealed targets while
    // returning false without throwing on frozen or non-extensible targets.
    return Object.hasOwn(target, key)
      ? Reflect.defineProperty(target, key, { value })
      : false;
  };

  const deleteExtraProperty = (target: T, key: PropertyKey): boolean =>
    useDirectSet
      ? delete (target as Record<PropertyKey, unknown>)[key]
      : Reflect.deleteProperty(target, key);

  const applyDelta = (target: T, delta: ExtrasDelta) => {
    const { removed, updatedKeys, updatedValues } = delta;
    if (removed !== undefined) {
      for (let i = 0; i < removed.length; i++) {
        const key = removed[i];
        if (!knownFields.has(key)) {
          unmarkTracked(target, key);
          if (deleteExtraProperty(target, key)) {
            unmarkDirty(target, key);
          }
        }
      }
    }
    if (updatedKeys !== undefined && updatedValues !== undefined) {
      for (let i = 0; i < updatedKeys.length; i++) {
        const key = updatedKeys[i];
        if (!knownFields.has(key)) {
          unmarkTracked(target, key);
          if (setExtraProperty(target, key, updatedValues[i])) {
            unmarkDirty(target, key);
          }
        }
      }
    }
  };

  const syncKey = (target: T, key: string, ackOnly = false) => {
    const epoch = getCurrentEpoch();
    if (epoch !== 0 && syncedEpochByTarget.get(target) === epoch) {
      return;
    }
    const res = bridge.syncKey(target, key, ackOnly);
    if (typeof res === 'boolean') {
      if (res && epoch !== 0) {
        syncedEpochByTarget.set(target, epoch);
      }
      return;
    }
    if (typeof res.removed === 'boolean') {
      unmarkTracked(target, key);
      const applied = res.removed
        ? deleteExtraProperty(target, key)
        : setExtraProperty(target, key, res.value);
      if (applied) {
        unmarkDirty(target, key);
      }
      if (res.inSync && epoch !== 0) {
        syncedEpochByTarget.set(target, epoch);
      }
      return;
    }
    applyDelta(target, res as ExtrasDelta);
    if (epoch !== 0) {
      syncedEpochByTarget.set(target, epoch);
    }
  };

  const syncAll = (target: T) => {
    const epoch = getCurrentEpoch();
    if (epoch !== 0 && syncedEpochByTarget.get(target) === epoch) {
      return;
    }
    const delta = bridge.syncAll(target);
    if (typeof delta === 'boolean') {
      if (delta && epoch !== 0) {
        syncedEpochByTarget.set(target, epoch);
      }
      return;
    }
    applyDelta(target, delta);
    if (epoch !== 0) {
      syncedEpochByTarget.set(target, epoch);
    }
  };

  const commit = (value: T) => {
    const untrackedTarget = untrackedProxyToTarget.get(value);
    if (untrackedTarget !== undefined) {
      // Fallback for callers manually invoking commit on an untracked proxy
      // (e.g. direct internal symbol call when cache is disabled).
      const record = untrackedTarget as unknown as Record<string, unknown>;
      const keys: string[] = [];
      const values: unknown[] = [];
      for (const key of Object.keys(untrackedTarget)) {
        if (!knownFields.has(key)) {
          keys.push(key);
          values.push(record[key]);
        }
      }
      if (keys.length === 0) {
        return;
      }
      const committedEpoch = bridge.commit(untrackedTarget, keys, values);
      invalidateEpoch();
      if (typeof committedEpoch === 'number' && committedEpoch !== 0) {
        syncedEpochByTarget.set(untrackedTarget, committedEpoch);
      }
      return;
    }

    const target = trackedProxyToTarget.get(value) ?? value;
    let tracked = hasAnyTracked ? trackedKeysByTarget.get(target) : undefined;
    if (tracked !== undefined) {
      if (getEpoch !== undefined) {
        invalidateEpoch();
      }
      const epoch = getCurrentEpoch();
      if (epoch === 0 || syncedEpochByTarget.get(target) !== epoch) {
        if (typeof tracked === 'string') {
          syncKey(target, tracked, false);
        } else {
          const snapshot = Array.isArray(tracked)
            ? tracked.slice()
            : [...tracked];
          for (let i = 0; i < snapshot.length; i++) {
            syncKey(target, snapshot[i], false);
          }
        }
        tracked = trackedKeysByTarget.get(target);
      }
    }

    const dirty = hasAnyDirty ? dirtyKeysByTarget.get(target) : undefined;
    if (dirty === undefined && tracked === undefined) {
      return;
    }

    const dirtyKeys =
      dirty === undefined
        ? undefined
        : typeof dirty === 'string'
          ? [dirty]
          : Array.isArray(dirty)
            ? dirty
            : [...dirty];
    const trackedKeys =
      tracked === undefined
        ? undefined
        : typeof tracked === 'string'
          ? [tracked]
          : Array.isArray(tracked)
            ? tracked
            : [...tracked];
    // Detach the current batch before reading values so re-entrant getters
    // mutating either new or already-read keys record into the next batch.
    if (dirty !== undefined) {
      dirtyKeysByTarget.delete(target);
    }
    if (tracked !== undefined) {
      trackedKeysByTarget.delete(target);
    }

    const keys =
      dirtyKeys === undefined
        ? trackedKeys!
        : trackedKeys === undefined
          ? dirtyKeys
          : [...dirtyKeys, ...trackedKeys];

    const values = new Array<unknown>(keys.length);
    const record = target as unknown as Record<string, unknown>;
    try {
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        values[i] = Object.hasOwn(target, key) ? record[key] : undefined;
      }

      const committedEpoch = bridge.commit(target, keys, values);
      invalidateEpoch();
      if (typeof committedEpoch === 'number' && committedEpoch !== 0) {
        syncedEpochByTarget.set(target, committedEpoch);
      }
    } catch (err) {
      if (dirtyKeys !== undefined) {
        for (let i = 0; i < dirtyKeys.length; i++) {
          markDirty(target, dirtyKeys[i]);
        }
      }
      if (trackedKeys !== undefined) {
        for (let i = 0; i < trackedKeys.length; i++) {
          markTracked(target, trackedKeys[i]);
        }
      }
      throw err;
    }

    // Keep mutable JS objects (and getter properties) passively tracked across
    // commits so in-place mutations via saved references (e.g. pitch -> normal
    // loader) are captured without clobbering newer native updates.
    for (let i = 0; i < keys.length; i++) {
      const val = values[i];
      if (
        (val !== null && typeof val === 'object') ||
        (!useDirectSet &&
          Object.getOwnPropertyDescriptor(target, keys[i])?.get !== undefined)
      ) {
        markTracked(target, keys[i]);
      }
    }
  };

  const createHandler = (
    trackDirty: boolean,
    proxyMap: WeakMap<object, T>,
  ): ProxyHandler<T> => ({
    get(target, prop, receiver) {
      if (typeof prop === 'string' && !knownFields.has(prop)) {
        syncKey(target, prop, false);
        const value = (target as Record<string, unknown>)[prop];
        if (
          trackDirty &&
          value !== null &&
          typeof value === 'object' &&
          Object.hasOwn(target, prop)
        ) {
          markTracked(target, prop);
        }
        return value;
      }
      if (proxyMap.get(receiver as object) === target) {
        return (target as Record<PropertyKey, unknown>)[prop];
      }
      return Reflect.get(target, prop, receiver);
    },
    set(target, prop, value, receiver) {
      if (proxyMap.get(receiver as object) === target) {
        if (typeof prop === 'string' && !knownFields.has(prop)) {
          if (useDirectSet && prop !== '__proto__') {
            (target as Record<string, unknown>)[prop] = value;
            syncKey(target, prop, true);
            if (trackDirty) {
              markDirty(target, prop);
            }
            return true;
          }
          const ok = Reflect.set(target, prop, value, target);
          if (ok) {
            syncKey(target, prop, true);
            if (trackDirty) {
              markDirty(target, prop);
            }
          }
          return ok;
        }
        return Reflect.set(target, prop, value, target);
      }
      return Reflect.set(target, prop, value, receiver);
    },
    has(target, prop) {
      if (isExtraKey(prop)) {
        syncKey(target, prop, false);
      }
      return prop in target;
    },
    deleteProperty(target, prop) {
      const custom = isExtraKey(prop);
      const ok = deleteExtraProperty(target, prop);
      if (ok && custom) {
        syncKey(target, prop, true);
        if (trackDirty) {
          markDirty(target, prop);
        }
      }
      return ok;
    },
    ownKeys(target) {
      syncAll(target);
      return Reflect.ownKeys(target);
    },
    getOwnPropertyDescriptor(target, prop) {
      if (isExtraKey(prop)) {
        syncKey(target, prop, false);
      }
      return Reflect.getOwnPropertyDescriptor(target, prop);
    },
    defineProperty(target, prop, descriptor) {
      const custom = isExtraKey(prop);
      if (custom) {
        syncKey(target, prop, false);
      }
      if (
        descriptor.writable === false ||
        descriptor.configurable === false ||
        'get' in descriptor ||
        'set' in descriptor
      ) {
        useDirectSet = false;
      }
      const ok = Reflect.defineProperty(target, prop, descriptor);
      if (
        ok &&
        custom &&
        trackDirty &&
        ('value' in descriptor || 'get' in descriptor || 'set' in descriptor)
      ) {
        markDirty(target, prop);
      }
      return ok;
    },
    preventExtensions(target) {
      useDirectSet = false;
      syncAll(target);
      return Reflect.preventExtensions(target);
    },
  });

  const trackingHandler = createHandler(true, trackedProxyToTarget);
  const syncOnlyHandler = createHandler(false, untrackedProxyToTarget);

  const wrap = <P extends T = T>(target: T, trackDirty = true): P => {
    const proxy = new Proxy(
      target,
      trackDirty ? trackingHandler : syncOnlyHandler,
    ) as P;
    (trackDirty ? trackedProxyToTarget : untrackedProxyToTarget).set(
      proxy,
      target,
    );
    return proxy;
  };

  return {
    wrap,
    unwrap,
    getTarget,
    syncAll,
    commit,
    invalidateEpoch,
  };
};
