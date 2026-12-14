import type {
  JsNativeSource,
  JsSourceFromJs,
  JsSourceWithLazyMap,
} from '@rspack/binding';
import binding from '@rspack/binding';
import * as webpackSources from 'webpack-sources';
import { RawSource, type Source, SourceMapSource } from 'webpack-sources';

const sourceCacheSymbol = Symbol.for('rspack.originalSource');
const nativeSources = new WeakMap<
  Source,
  { handle: JsNativeSource; bufferExposed: boolean }
>();
const toBindingSource = Symbol('rspack.toBindingSource');
const sourceMapOverrides = new WeakMap<
  SourceMapSource,
  { value: string | undefined }
>();
type SourceWithCache = SourceMapSource & {
  [sourceCacheSymbol]?: JsSourceWithLazyMap;
};
type SourceWithBinding = Source & {
  [toBindingSource]?: () => JsSourceFromJs | null;
};

function toSourceGraph(source: Source): JsSourceFromJs {
  const native = nativeSources.get(source);
  if (native) return { kind: 'native', handle: native.handle };
  return (
    (source as SourceWithBinding)[toBindingSource]?.call(source) ??
    serializeSource(source)
  );
}

function serializeSource(source: Source): JsSourceFromJs {
  const content = source.source();
  if (Buffer.isBuffer(content)) return { kind: 'raw', content };
  const map = source.map?.({ columns: true });
  return { kind: 'raw', content, map: map ? JSON.stringify(map) : undefined };
}

function replaceSourceMap(source: SourceWithCache, value: string | undefined) {
  if (
    !Object.getOwnPropertyDescriptor(source, '_sourceMapAsString')?.configurable
  ) {
    return false;
  }
  Object.defineProperty(source, '_sourceMapAsString', {
    value,
    writable: true,
    configurable: true,
    enumerable: true,
  });
  delete source[sourceCacheSymbol];
  return true;
}

function setSourceMap(this: SourceWithCache, value: string | undefined) {
  if (replaceSourceMap(this, value)) return;
  if (Object.isFrozen(this)) {
    throw new TypeError(
      "Cannot assign to read only property '_sourceMapAsString'",
    );
  }
  // A sealed source keeps the accessor; preserve its writable value for clearCache().
  sourceMapOverrides.set(this, { value });
}

function getSourceMap(this: SourceWithCache): string | undefined {
  const override = sourceMapOverrides.get(this);
  if (override) return override.value;
  const cache = this[sourceCacheSymbol];
  // Preserve extracted getters after the instance has materialized its map.
  if (!cache) return this._sourceMapAsString;
  const map = cache.map;
  const json = typeof map === 'string' ? map : map!();
  cache.map = json;
  // Frozen/sealed sources can still read the shared JSON without changing their descriptors.
  replaceSourceMap(this, json);
  return json;
}

function clearSourceCache(
  this: SourceWithCache,
  options?: Source.ClearCacheOptions,
  visited?: WeakSet<Source>,
) {
  // An unread native map has no JS map caches to release. Avoid probing its getter.
  if (typeof this[sourceCacheSymbol]?.map === 'function') {
    options = { ...options, maps: false };
  }
  SourceMapSource.prototype.clearCache.call(this, options, visited);
}

export class RspackConcatSource extends webpackSources.ConcatSource {
  [toBindingSource](): JsSourceFromJs | null {
    if (Object.getPrototypeOf(this) !== RspackConcatSource.prototype) {
      return null;
    }
    return {
      kind: 'concat',
      children: this.getChildren().map(toSourceGraph),
    };
  }
}

export class RspackReplaceSource extends webpackSources.ReplaceSource {
  [toBindingSource](): JsSourceFromJs | null {
    if (Object.getPrototypeOf(this) !== RspackReplaceSource.prototype) {
      return null;
    }
    return {
      kind: 'replace',
      original: toSourceGraph(this.original()),
      replacements: this.getReplacements(),
      fallback: () => serializeSource(this),
    };
  }
}

const { isDualStringBufferCachingEnabled, internString } =
  webpackSources.util.stringBufferUtils;

function assetBuffer(this: RawSource | SourceMapSource) {
  const native = nativeSources.get(this)!;
  const bytes = this._valueAsBuffer;
  // Disabling dual caching only affects new conversions. Keep private bytes isolated.
  if (bytes !== undefined && native.bufferExposed) return bytes;
  if (!isDualStringBufferCachingEnabled()) {
    return bytes === undefined ? native.handle.getBuffer() : Buffer.from(bytes);
  }
  native.bufferExposed = true;
  if (bytes !== undefined) return bytes;
  const buffer = native.handle.getBuffer();
  if (!Object.isFrozen(this)) this._valueAsBuffer = buffer;
  return buffer;
}

function assetText(this: RawSource | SourceMapSource) {
  if (this._valueAsString !== undefined) return this._valueAsString;
  const native = nativeSources.get(this)!;
  const bytes = this._valueAsBuffer;
  // Only decode an existing buffer if no plugin could have modified it.
  const text =
    bytes !== undefined && !native.bufferExposed
      ? bytes.toString('utf8')
      : native.handle.getText();
  if (
    (bytes !== undefined && !isDualStringBufferCachingEnabled()) ||
    Object.isFrozen(this)
  ) {
    return text;
  }
  if (this instanceof RawSource) {
    this._value = this._valueAsString = internString(text);
  } else {
    this._valueAsString = text;
  }
  return this._valueAsString;
}

const textAssetMethods = {
  buffer: { value: assetBuffer, writable: true, configurable: true },
  source: { value: assetText, writable: true, configurable: true },
};

// RawSource.updateHash assumes the constructor populated at least one form.
function updateRawAssetHash(this: RawSource, hash: webpackSources.HashLike) {
  hash.update('RawSource');
  hash.update(this._valueAsBuffer ?? this._valueAsString ?? this.buffer());
}

function clearRawAssetCache(
  this: RawSource,
  options?: Source.ClearCacheOptions,
  visited?: WeakSet<Source>,
) {
  if (visited?.has(this)) return;
  visited?.add(this);
  if (
    options?.source === false ||
    this._valueAsBuffer === undefined ||
    Object.isFrozen(this)
  ) {
    return;
  }
  // The native snapshot can restore the bytes even before the first text read.
  this._valueAsBuffer = undefined;
  nativeSources.get(this)!.bufferExposed = false;
}

const rawTextAssetMethods = {
  ...textAssetMethods,
  clearCache: { value: clearRawAssetCache, writable: true, configurable: true },
  updateHash: { value: updateRawAssetHash, writable: true, configurable: true },
};

export class SourceAdapter {
  static fromBinding(cache: JsSourceWithLazyMap): Source {
    // webpack-sources needs an initial value even for a deferred native snapshot.
    const content = cache.source ?? '';
    let source: RawSource | SourceMapSource;
    if (!cache.map) {
      source = new RawSource(content, cache.textSize !== undefined);
    } else if (typeof cache.map === 'string') {
      source = new SourceMapSource(content, 'inmemory://from rust', cache.map);
    } else {
      const sourceMapSource = new SourceMapSource(
        content,
        'inmemory://from rust',
      );
      sourceMapSource._hasSourceMap = true;
      Object.defineProperties(sourceMapSource, {
        [sourceCacheSymbol]: { value: cache, configurable: true },
        clearCache: {
          value: clearSourceCache,
          writable: true,
          configurable: true,
        },
        _sourceMapAsString: {
          get: getSourceMap,
          set: setSourceMap,
          configurable: true,
          enumerable: true,
        },
      });
      source = sourceMapSource;
    }

    if (cache.nativeSource) {
      nativeSources.set(source, {
        handle: cache.nativeSource,
        bufferExposed: false,
      });
      if (cache.textSize !== undefined) {
        source._cachedSize = cache.textSize;
        source._valueAsString = undefined;
        if (source instanceof RawSource) {
          source._value = undefined;
          Object.defineProperties(source, rawTextAssetMethods);
        } else {
          Object.defineProperties(source, textAssetMethods);
        }
      }
    }
    return source;
  }

  static toBinding(source: Source): JsSourceFromJs {
    const graph = toSourceGraph(source);
    if (graph.kind === 'raw' || graph.kind === 'native') return graph;
    return { kind: 'native', handle: binding.JsNativeSource.fromSource(graph) };
  }
}
