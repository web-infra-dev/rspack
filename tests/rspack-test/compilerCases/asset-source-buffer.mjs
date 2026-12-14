import { createHash } from 'node:crypto';

function digest(source) {
  const hash = createHash('sha256');
  source.updateHash(hash);
  return hash.digest('hex');
}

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
        expect(source._valueAsString).toBeUndefined();
        expect(source._valueAsBuffer).toBeUndefined();
        if (input instanceof RawSource) {
          expect(digest(compilation.assets[name])).toBe(digest(input));
        }
        const bytes = source.buffer();
        expect(bytes).toEqual(Buffer.from(expected));
        expect(source._valueAsString).toBeUndefined();
        source.clearCache();
        if (input instanceof SourceMapSource) {
          expect(typeof source[Symbol.for('rspack.originalSource')].map).toBe(
            'function',
          );
        }
        bytes.fill(0);

        const fresh = compilation.getAsset(name).source;
        expect(fresh.source()).toBe(expected);
        expect(fresh._valueAsBuffer).toBeUndefined();
        expect(fresh.buffer()).toEqual(Buffer.from(expected));
        compilation.updateAsset(name, new RawSource('updated'));
        expect(compilation.assets[name].source()).toBe('updated');
        expect(source.source()).toBe(expected);
        expect(source.map()).toEqual(input.map());
        source.clearCache();
        expect(source.source()).toBe(expected);
      }

      const edited = new ReplaceSource(new RawSource('x!'));
      edited.replace(0, 0, text);
      compilation.emitAsset('edited.txt', edited);
      const snapshot = compilation.assets['edited.txt'];
      compilation.deleteAsset('edited.txt');
      const bytes = snapshot.buffer();
      expect(bytes).toEqual(Buffer.from(edited.source()));
      bytes.fill(0);
      expect(snapshot.source()).toBe(edited.source());

      compilation.emitAsset('snapshot.txt', new RawSource(text));
      const frozen = Object.freeze(compilation.assets['snapshot.txt']);
      expect(frozen.source()).toBe(text);
      frozen.buffer().fill(0);
      expect(frozen.source()).toBe(text);

      const caching = compiler.rspack.sources.util.stringBufferUtils;
      const wasCaching = caching.isDualStringBufferCachingEnabled();
      try {
        caching.disableDualStringBufferCaching();
        const uncached = compilation.assets['snapshot.txt'];
        uncached.buffer().fill(0);
        expect(uncached.source()).toBe(text);
        expect(uncached.buffer()).toEqual(Buffer.from(text));
      } finally {
        if (wasCaching) caching.enableDualStringBufferCaching();
      }

      const binary = Buffer.from([0, 255, 128]);
      compilation.emitAsset('binary.bin', new RawSource(binary));
      const source = compilation.assets['binary.bin'];
      expect(source.isBuffer()).toBe(true);
      expect(source.size()).toBe(binary.length);
      Object.freeze(source);
      expect(source.source()).toBe(source.buffer());
      expect(source.buffer()).toEqual(binary);
      source.buffer().fill(1);
      expect(compilation.assets['binary.bin'].source()).toEqual(binary);
    });
  },
};
