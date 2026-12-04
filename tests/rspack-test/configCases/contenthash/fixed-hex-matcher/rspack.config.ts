import { defineConfig } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';

class TestPlugin {
  private readonly length: number;
  private readonly mixed: boolean;
  private readonly prefilter: boolean;

  constructor(length: number, mixed: boolean, prefilter: boolean) {
    this.length = length;
    this.mixed = mixed;
    this.prefilter = prefilter;
  }

  apply(compiler: Compiler) {
    const oldHash = (
      this.prefilter ? '412378bbe721ac25' : 'aabbccddaabbccdd'
    ).slice(0, this.length);
    const newHash = 'feedfacefeedface'.slice(0, this.length);
    new rspack.DefinePlugin({
      ENTRY_CONTENT_HASH: JSON.stringify(oldHash),
      ENTRY_REPLACEMENT_HASH: JSON.stringify(newHash),
    }).apply(compiler);
    const overlappingHash = `${oldHash.slice(1)}f`;
    const shortHashes = [10, 8, 6].map((length) => oldHash.slice(0, length));
    const replacements = new Map([
      [oldHash, newHash],
      [overlappingHash, 'ffffffffffffffff'.slice(0, this.length)],
    ]);
    if (this.mixed) {
      for (const hash of shortHashes) {
        replacements.set(hash, '0123456789'.slice(0, hash.length));
      }
    }
    // The first hash follows empty SIMD blocks and crosses a block boundary.
    // The second crosses a stream buffer.
    const beforeHash = this.prefilter
      ? `0123456789abcdef${'z'.repeat(495)}`
      : 'z'.repeat(44);
    const prefix = `/*${beforeHash}${oldHash}f😀`;
    const shortReferences = this.mixed ? `:${shortHashes.join(':')}` : '';
    const padding = this.prefilter ? 'z' : '0';
    const source = `${prefix}${padding.repeat(64 * 1024 - 3 - Buffer.byteLength(prefix))}${oldHash}${shortReferences}*/`;
    const densePrefix = this.prefilter
      ? '0123456789abcdef'.repeat(256)
      : '0'.repeat(256);
    const denseSource = `${densePrefix}${oldHash}f`;
    const zeroPadding = '\0'.repeat(8);
    const paddedReferences = `${shortHashes[2]}\0\0:${shortHashes[1]}${zeroPadding}`;
    const tenBytePadding = '\0'.repeat(6);

    compiler.hooks.thisCompilation.tap('Test', (compilation) => {
      const { RawSource, SourceMapSource } = compiler.webpack.sources;
      rspack.optimize.RealContentHashPlugin.getCompilationHooks(
        compilation,
      ).updateHash.tap('Test', (_, hash) => replacements.get(hash));

      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
        },
        () => {
          // Exercise a rare-byte prefilter with the small dictionary and
          // plain SIMD scanning with the larger one.
          const extraHashes = this.prefilter
            ? ['7ed096ab', 'c190658e4b']
            : Array.from({ length: 128 }, (_, i) => {
                const hex = (Math.imul(i + 1, 0x9e3779b1) >>> 0)
                  .toString(16)
                  .padStart(8, '0');
                return (hex + hex).slice(0, Math.max(8, this.length));
              });
          if (!this.prefilter) {
            const shortestLength = this.mixed ? 6 : this.length;
            // A run of zeroes has a zero shift and a possible prefix, but
            // matches neither pattern. The next hash must still be replaced.
            extraHashes.push(
              '0000' + 'd'.repeat(shortestLength - 4),
              'e'.repeat(shortestLength - 4) + '0000',
            );
          }
          compilation.emitAsset(
            `owned.${oldHash}.txt`,
            new RawSource(this.mixed ? oldHash : 'owned'),
            { contenthash: [oldHash, overlappingHash, ...extraHashes] },
          );
          if (this.mixed) {
            // The shorter hashes depend on the long hash. Treating its
            // prefixes as extra matches would also add edges back to them.
            compilation.emitAsset(
              `short.${shortHashes.join('.')}.txt`,
              new RawSource(oldHash),
              { contenthash: shortHashes },
            );
            compilation.emitAsset(
              'padded.txt',
              new RawSource(paddedReferences),
            );
            compilation.emitAsset(
              'padded-ten.txt',
              new RawSource(`${shortHashes[0]}${tenBytePadding}`),
            );
          }
          compilation.emitAsset('dense.txt', new RawSource(denseSource));
          compilation.emitAsset(
            'mapped.js',
            new SourceMapSource(source, 'original.js', {
              version: 3,
              file: 'mapped.js',
              sources: ['original.js'],
              sourcesContent: [source],
              names: [],
              mappings: 'AAAA',
            }),
          );
        },
      );

      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
        },
        () => {
          let expected = source.replaceAll(oldHash, newHash);
          if (this.mixed) {
            for (const hash of shortHashes) {
              expected = expected.replaceAll(hash, replacements.get(hash)!);
            }
            expect(
              compilation
                .getAsset('short.0123456789.01234567.012345.txt')
                ?.source.source(),
            ).toBe(newHash);
            expect(compilation.getAsset('padded.txt')?.source.source()).toBe(
              `012345\0\0:01234567${zeroPadding}`,
            );
            expect(
              compilation.getAsset('padded-ten.txt')?.source.source(),
            ).toBe(`0123456789${tenBytePadding}`);
          }
          expect(compilation.getAsset(`owned.${newHash}.txt`)).toBeDefined();
          expect(compilation.getAsset('dense.txt')?.source.source()).toBe(
            denseSource.replace(oldHash, newHash),
          );
          const mapped = compilation.getAsset('mapped.js')!;
          expect(mapped.source.source().toString().startsWith(expected)).toBe(
            true,
          );
          const map = compilation.getAsset(mapped.info.related!.sourceMap!)!;
          expect(
            JSON.parse(map.source.source().toString()).sourcesContent,
          ).toEqual([expected]);
        },
      );
    });
  }
}

export default defineConfig(
  [
    { length: 8, mixed: false },
    { length: 10, mixed: false },
    { length: 16, mixed: false },
    { length: 16, mixed: true },
    { length: 16, mixed: true, prefilter: true },
    { length: 16, mixed: true, hashDigest: 'base64' as const },
  ].map(({ length, mixed, hashDigest, prefilter = false }, index) => ({
    mode: 'production',
    devtool: 'source-map',
    output: {
      filename: `bundle${index}.[contenthash:${length}].js`,
      sourceMapFilename: `[file].[contenthash:${length}].map`,
      hashDigest,
    },
    optimization: { minimize: false, realContentHash: true },
    plugins: [new TestPlugin(length, mixed, prefilter)],
  })),
);
