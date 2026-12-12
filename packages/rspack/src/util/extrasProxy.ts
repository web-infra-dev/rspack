export interface ExtraKeySyncResult {
  removed: boolean;
  value?: unknown;
}

export interface ExtrasDelta {
  removed: string[];
  updatedKeys: string[];
  updatedValues: unknown[];
}

export interface ExtrasBridge<T extends object> {
  /** Known string keys belonging to the native wrapper (never synced as extras). */
  knownFields: ReadonlySet<string>;
  /**
   * Lazily sync a single key from Rust, or only acknowledge its current Rust
   * version when `ackOnly` is true.
   * Returns `null` if unchanged, or `{ removed, value }` when updated/removed.
   */
  syncKey(target: T, key: string, ackOnly: boolean): ExtraKeySyncResult | null;
  /** Sync all remaining out-of-date extra keys from Rust. */
  syncAll(target: T): ExtrasDelta | null;
  /** Commit dirty extras to Rust (`undefined` values represent removals). */
  commit(target: T, keys: string[], values: unknown[]): void;
}

export interface ExtrasProxyController<T extends object> {
  wrap<P extends T = T>(target: T): P;
  unwrap(value: unknown): T;
  getTarget(value: unknown): T | undefined;
  syncAll(target: T): void;
  commit(target: T): void;
}

/**
 * Creates a reusable Proxy controller for native-backed JS objects with
 * extensible `Record<string, any>` extra fields (e.g. `BuildInfo`, `AssetInfo`).
 *
 * Uses a single shared `ProxyHandler` across all instances and compact single-key
 * dirty tracking (`string | Set<string>`) to minimize V8 heap overhead.
 */
export const createExtrasProxyController = <T extends object>(
  bridge: ExtrasBridge<T>,
): ExtrasProxyController<T> => {
  const { knownFields } = bridge;
  const proxyToTarget = new WeakMap<object, T>();
  const dirtyKeysByTarget = new WeakMap<T, string | Set<string>>();

  const isExtraKey = (prop: PropertyKey): prop is string =>
    typeof prop === 'string' && !knownFields.has(prop);

  const getTarget = (value: unknown): T | undefined =>
    value !== null && typeof value === 'object'
      ? proxyToTarget.get(value)
      : undefined;

  const unwrap = (value: unknown): T => {
    const target = getTarget(value);
    return target !== undefined ? target : (value as T);
  };

  const markDirty = (target: T, key: string) => {
    const dirty = dirtyKeysByTarget.get(target);
    if (dirty === undefined) {
      dirtyKeysByTarget.set(target, key);
    } else if (typeof dirty === 'string') {
      if (dirty !== key) {
        dirtyKeysByTarget.set(target, new Set([dirty, key]));
      }
    } else {
      dirty.add(key);
    }
  };

  const unmarkDirty = (target: T, key: string) => {
    const dirty = dirtyKeysByTarget.get(target);
    if (dirty === undefined) {
      return;
    }
    if (typeof dirty === 'string') {
      if (dirty === key) {
        dirtyKeysByTarget.delete(target);
      }
      return;
    }
    dirty.delete(key);
    if (dirty.size === 0) {
      dirtyKeysByTarget.delete(target);
    }
  };

  const defineExtraProperty = (target: T, key: string, value: unknown) => {
    Object.defineProperty(target, key, {
      value,
      writable: true,
      enumerable: true,
      configurable: true,
    });
  };

  const syncKey = (target: T, key: string, ackOnly = false) => {
    const res = bridge.syncKey(target, key, ackOnly);
    if (res === null) {
      return;
    }
    if (res.removed) {
      Reflect.deleteProperty(target, key);
    } else {
      defineExtraProperty(target, key, res.value);
    }
    unmarkDirty(target, key);
  };

  const syncAll = (target: T) => {
    const delta = bridge.syncAll(target);
    if (delta === null) {
      return;
    }
    const { removed, updatedKeys, updatedValues } = delta;
    for (let i = 0; i < removed.length; i++) {
      const key = removed[i];
      if (!knownFields.has(key)) {
        Reflect.deleteProperty(target, key);
        unmarkDirty(target, key);
      }
    }
    for (let i = 0; i < updatedKeys.length; i++) {
      const key = updatedKeys[i];
      if (!knownFields.has(key)) {
        defineExtraProperty(target, key, updatedValues[i]);
        unmarkDirty(target, key);
      }
    }
  };

  const commit = (target: T) => {
    const dirty = dirtyKeysByTarget.get(target);
    if (dirty === undefined) {
      return;
    }
    const keys = typeof dirty === 'string' ? [dirty] : [...dirty];
    const values = new Array<unknown>(keys.length);
    const record = target as unknown as Record<string, unknown>;
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      values[i] = Object.hasOwn(target, key) ? record[key] : undefined;
    }

    bridge.commit(target, keys, values);

    // Re-read in case a user getter mutated another extra key during commit.
    const currentDirty = dirtyKeysByTarget.get(target);
    if (currentDirty === undefined) {
      return;
    }
    if (typeof currentDirty === 'string') {
      if (keys.includes(currentDirty)) {
        dirtyKeysByTarget.delete(target);
      }
    } else {
      for (let i = 0; i < keys.length; i++) {
        currentDirty.delete(keys[i]);
      }
      if (currentDirty.size === 0) {
        dirtyKeysByTarget.delete(target);
      }
    }
  };

  const handler: ProxyHandler<T> = {
    get(target, prop, receiver) {
      const custom = isExtraKey(prop);
      if (custom) {
        syncKey(target, prop, false);
      }
      const actualReceiver =
        !custom &&
        receiver !== null &&
        typeof receiver === 'object' &&
        proxyToTarget.get(receiver) === target
          ? target
          : receiver;
      const value = Reflect.get(target, prop, actualReceiver);
      if (
        custom &&
        value !== null &&
        typeof value === 'object' &&
        Object.hasOwn(target, prop)
      ) {
        markDirty(target, prop);
      }
      return value;
    },
    set(target, prop, value, receiver) {
      const isDirectReceiver =
        receiver !== null &&
        typeof receiver === 'object' &&
        proxyToTarget.get(receiver) === target;
      const custom = isExtraKey(prop);
      const ok = Reflect.set(
        target,
        prop,
        value,
        isDirectReceiver ? target : receiver,
      );
      if (ok && isDirectReceiver && custom) {
        syncKey(target, prop, true);
        markDirty(target, prop);
      }
      return ok;
    },
    has(target, prop) {
      if (isExtraKey(prop)) {
        syncKey(target, prop, false);
      }
      return Reflect.has(target, prop);
    },
    deleteProperty(target, prop) {
      const custom = isExtraKey(prop);
      const ok = Reflect.deleteProperty(target, prop);
      if (ok && custom) {
        syncKey(target, prop, true);
        markDirty(target, prop);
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
      const ok = Reflect.defineProperty(target, prop, descriptor);
      if (ok && custom) {
        markDirty(target, prop);
      }
      return ok;
    },
    preventExtensions(target) {
      syncAll(target);
      return Reflect.preventExtensions(target);
    },
  };

  const wrap = <P extends T = T>(target: T): P => {
    const proxy = new Proxy(target, handler) as P;
    proxyToTarget.set(proxy, target);
    return proxy;
  };

  return {
    wrap,
    unwrap,
    getTarget,
    syncAll,
    commit,
  };
};
