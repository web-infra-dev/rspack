import type {
  JsNativeSource,
  JsSource,
  JsSourceFromJs,
  JsSourceWithLazyMap,
} from '@rspack/binding';
import binding from '@rspack/binding';
import * as webpackSources from 'webpack-sources';
import { RawSource, type Source, SourceMapSource } from 'webpack-sources';

const sourceCacheSymbol = Symbol.for('rspack.originalSource');
const nativeSources = new WeakMap<Source, JsNativeSource>();
const toBindingSource = Symbol('rspack.toBindingSource');
const sourceMapOverrides = new WeakMap<
  SourceMapSource,
  { value: string | undefined }
>();
type MapCache = Pick<JsSourceWithLazyMap, 'map'>;
type SourceWithCache = SourceMapSource & {
  [sourceCacheSymbol]?: MapCache;
};
type SourceWithBinding = Source & {
  [toBindingSource]?: () => JsSourceFromJs | null;
};

function toSourceGraph(source: Source): JsSourceFromJs {
  const native = nativeSources.get(source);
  if (native) return { kind: 'native', handle: native };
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

function createLazySourceMapSource(value: string | Buffer, cache: MapCache) {
  const sourceMapSource = new SourceMapSource(value, 'inmemory://from rust');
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
  return sourceMapSource;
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

function assetSize(this: RawSource | SourceMapSource) {
  if (this._cachedSize !== undefined) return this._cachedSize;
  const size = nativeSources.get(this)!.size();
  if (Object.isExtensible(this)) this._cachedSize = size;
  return size;
}

function assetBuffer(this: RawSource | SourceMapSource) {
  if (this._valueAsBuffer !== undefined) return this._valueAsBuffer;
  const bytes = nativeSources.get(this)!.getBuffer();
  if (isDualStringBufferCachingEnabled() && !Object.isFrozen(this)) {
    this._valueAsBuffer = bytes;
  }
  return bytes;
}

function assetText(this: RawSource | SourceMapSource) {
  if (this._valueAsString !== undefined) return this._valueAsString;
  // The JS buffer is writable. Always read text from the immutable snapshot.
  const text = nativeSources.get(this)!.getText();
  if (!isDualStringBufferCachingEnabled() || Object.isFrozen(this)) return text;
  if (this instanceof RawSource) {
    this._value = this._valueAsString = internString(text);
  } else {
    this._valueAsString = text;
  }
  return this._valueAsString;
}

function updateRawAssetHash(this: RawSource, hash: webpackSources.HashLike) {
  // RawSource.updateHash assumes the constructor already populated one form.
  hash.update('RawSource');
  hash.update(this._valueAsBuffer ?? this._valueAsString ?? this.buffer());
}

const textMethods = {
  buffer: { value: assetBuffer, writable: true, configurable: true },
  source: { value: assetText, writable: true, configurable: true },
  size: { value: assetSize, writable: true, configurable: true },
};
const rawTextMethods = {
  ...textMethods,
  updateHash: { value: updateRawAssetHash, writable: true, configurable: true },
};

export class SourceAdapter {
  static fromAsset(nativeSource: JsNativeSource): Source {
    const binary = nativeSource.isBuffer();
    // Keep webpack-sources class identity without eagerly transferring content.
    const map = binary ? null : nativeSource.getLazyMap();
    const asset = map
      ? createLazySourceMapSource('', { map })
      : new RawSource('');
    nativeSources.set(asset, nativeSource);
    asset._valueAsString = undefined;
    if (binary) {
      // Binary source() and buffer() share a single mutable Buffer, even on
      // frozen sources or when dual string/buffer caching is disabled.
      let bytes: Buffer | undefined;
      const get = () => (bytes ??= nativeSource.getBuffer());
      Object.defineProperties(asset, {
        _valueIsBuffer: { value: true },
        _value: { get },
        _valueAsBuffer: { get },
        size: textMethods.size,
      });
    } else if (asset instanceof RawSource) {
      asset._value = undefined;
      Object.defineProperties(asset, rawTextMethods);
    } else {
      Object.defineProperties(asset, textMethods);
    }
    return asset;
  }

  static fromBinding(cache: JsSource | JsSourceWithLazyMap): Source {
    let source: Source;
    if (!cache.map) {
      source = new RawSource(cache.source);
    } else if (typeof cache.map === 'string') {
      source = new SourceMapSource(
        cache.source,
        'inmemory://from rust',
        cache.map,
      );
    } else {
      source = createLazySourceMapSource(cache.source, cache);
    }

    return source;
  }

  static toBinding(source: Source): JsSourceFromJs {
    const graph = toSourceGraph(source);
    if (graph.kind === 'raw' || graph.kind === 'native') return graph;
    return { kind: 'native', handle: binding.JsNativeSource.fromSource(graph) };
  }
}
