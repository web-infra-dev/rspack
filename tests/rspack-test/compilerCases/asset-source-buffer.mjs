/** @type {import('@rspack/test-tools').TCompilerCaseConfig} */
export default {
  description: 'should preserve text and binary asset snapshots across buffer reads',
  compiler(_context, compiler) {
    const { RawSource, ReplaceSource, SourceMapSource } = compiler.rspack.sources;
    compiler.hooks.thisCompilation.tap('AssetSourceBuffer', compilation => {
      const text = '你好 🦀';
      const map = {
        version: 3,
        sources: ['input.js'],
        sourcesContent: [text],
        names: [],
        mappings: 'AAAA',
      };
      for (const [name, input] of [
        ['text.txt', new RawSource(text)],
        ['mapped.js', new SourceMapSource(text, 'input.js', map)],
        ['empty.txt', new RawSource('')],
      ]) {
        compilation.emitAsset(name, input);
        const source = compilation.assets[name];
        const expected = input.source();
        expect(source).toBeInstanceOf(input.constructor);
        expect(source.size()).toBe(Buffer.byteLength(expected));
        expect(source._valueAsBuffer).toBeUndefined();
        expect(source._valueAsString).toBeUndefined();
        const bytes = source.buffer();
        expect(bytes).toEqual(Buffer.from(expected));
        expect(source._valueAsString).toBeUndefined();
        const visited = new WeakSet();
        source.clearCache({ source: false }, visited);
        source.clearCache(undefined, visited);
        expect(source.buffer()).toBe(bytes);
        source.clearCache();
        bytes.fill(0);
        if (input instanceof RawSource) {
          expect(source._valueAsBuffer).toBeUndefined();
          expect(source._valueAsString).toBeUndefined();
          const restored = source.buffer();
          expect(restored).not.toBe(bytes);
          expect(restored).toEqual(Buffer.from(expected));
        } else {
          // Reading bytes and clearing caches must leave the map pending.
          const cache = source[Symbol.for('rspack.originalSource')];
          expect(typeof cache.map).toBe('function');
        }

        const fresh = compilation.getAsset(name).source;
        expect(fresh.source()).toBe(expected);
        expect(fresh._valueAsBuffer).toBeUndefined();
        fresh.clearCache();
        expect(fresh.buffer()).toEqual(Buffer.from(expected));
        const deferred = compilation.assets[name];
        compilation.updateAsset(name, new RawSource('updated'));
        expect(deferred.source()).toBe(expected);
        expect(deferred._valueAsBuffer).toBeUndefined();
        expect(deferred.buffer()).toEqual(Buffer.from(expected));
        expect(compilation.assets[name].source()).toBe('updated');
        expect(source.source()).toBe(expected);
        expect(source.map()).toEqual(input.map());
        source.clearCache();
        expect(source.sourceAndMap()).toEqual(input.sourceAndMap());
      }

      const edited = new ReplaceSource(new RawSource('x' + text));
      edited.replace(0, 0, '');
      compilation.emitAsset('edited.txt', edited);
      const rendered = compilation.assets['edited.txt'];
      expect(rendered._valueAsBuffer).toEqual(Buffer.from(text));
      expect(rendered.source()).toBe(text);
      const exposed = compilation.assets['edited.txt'];
      exposed.buffer().fill(0);
      expect(exposed.source()).toBe(text);

      compilation.emitAsset('snapshot.txt', new RawSource(text));
      const hash = compiler.rspack.util.createHash('xxhash64');
      const expectedHash = compiler.rspack.util.createHash('xxhash64');
      compilation.assets['snapshot.txt'].updateHash(hash);
      new RawSource(text).updateHash(expectedHash);
      expect(hash.digest('hex')).toBe(expectedHash.digest('hex'));

      const frozen = Object.freeze(compilation.assets['snapshot.txt']);
      expect(frozen.source()).toBe(text);
      frozen.buffer().fill(0);
      expect(frozen.source()).toBe(text);

      const caching = compiler.rspack.sources.util.stringBufferUtils;
      const wasCaching = caching.isDualStringBufferCachingEnabled();
      try {
        if (!wasCaching) caching.enableDualStringBufferCaching();
        compilation.emitAsset(
          'cached.js',
          new SourceMapSource(text, 'input.js', map),
        );
        const cached = ['snapshot.txt', 'cached.js', 'edited.txt'].map((name) => {
          const asset = compilation.assets[name];
          return [asset, asset.buffer()];
        });
        caching.disableDualStringBufferCaching();
        for (const [asset, bytes] of cached) {
          expect(asset.buffer()).toBe(bytes);
        }
        const composite = compilation.assets['edited.txt'];
        composite.buffer().fill(0);
        expect(composite.buffer()).toEqual(Buffer.from(text));
        expect(composite.source()).toBe(text);

        const uncached = compilation.assets['snapshot.txt'];
        uncached.buffer().fill(0);
        expect(uncached.source()).toBe(text);
        expect(uncached._valueAsBuffer).toBeUndefined();
        expect(uncached.buffer()).toEqual(Buffer.from(text));
      } finally {
        if (wasCaching) caching.enableDualStringBufferCaching();
        else caching.disableDualStringBufferCaching();
      }

      const binary = Buffer.from([0, 255, 128]);
      compilation.emitAsset('binary.bin', new RawSource(binary));
      const source = compilation.assets['binary.bin'];
      expect(source.isBuffer()).toBe(true);
      expect(source.source()).toBe(source.buffer());
      expect(source.buffer()).toEqual(binary);
      source.buffer().fill(1);
      expect(compilation.assets['binary.bin'].source()).toEqual(binary);
    });
  },
};
