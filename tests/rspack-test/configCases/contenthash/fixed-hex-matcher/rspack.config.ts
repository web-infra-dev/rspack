import { defineConfig } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';

class TestPlugin {
  private readonly length: number;
  private readonly mixed: boolean;

  constructor(length: number, mixed: boolean) {
    this.length = length;
    this.mixed = mixed;
  }

  apply(compiler: Compiler) {
    const oldHash = 'aabbccddaabbccdd'.slice(0, this.length);
    const newHash = 'feedfacefeedface'.slice(0, this.length);
    const overlappingHash = `${oldHash.slice(1)}f`;
    const shortHashes = [oldHash.slice(0, 8), oldHash.slice(0, 6)];
    const replacements = new Map([
      [oldHash, newHash],
      [overlappingHash, 'ffffffffffffffff'.slice(0, this.length)],
    ]);
    if (this.mixed) {
      replacements.set(shortHashes[0], '01234567');
      replacements.set(shortHashes[1], '012345');
    }
    // The first hash follows empty SIMD blocks and crosses a block boundary.
    // The second crosses a stream buffer.
    const prefix = `/*${'z'.repeat(44)}${oldHash}f😀`;
    const shortReferences = this.mixed ? `:${shortHashes.join(':')}` : '';
    const source = `${prefix}${'z'.repeat(64 * 1024 - 3 - Buffer.byteLength(prefix))}${oldHash}${shortReferences}*/`;
    const denseSource = `${'a'.repeat(160)}${oldHash}f`;
    const zeroPadding = '\0'.repeat(8);
    const paddedReferences = `${shortHashes[1]}\0\0:${shortHashes[0]}${zeroPadding}`;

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
          // Use varied starting and rare bytes so the 8- and 16-byte cases
          // also exercise the hex scan without an Aho-Corasick prefilter.
          const extraHashes = Array.from({ length: 128 }, (_, i) => {
            const hex = (Math.imul(i + 1, 0x9e3779b1) >>> 0)
              .toString(16)
              .padStart(8, '0');
            return (hex + hex).slice(0, Math.max(8, this.length));
          });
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
            expected = expected
              .replaceAll(shortHashes[0], '01234567')
              .replaceAll(shortHashes[1], '012345');
            expect(
              compilation
                .getAsset('short.01234567.012345.txt')
                ?.source.source(),
            ).toBe(newHash);
            expect(compilation.getAsset('padded.txt')?.source.source()).toBe(
              `012345\0\0:01234567${zeroPadding}`,
            );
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
    { length: 16, mixed: false },
    { length: 16, mixed: true },
    { length: 16, mixed: true, hashDigest: 'base64' as const },
  ].map(({ length, mixed, hashDigest }) => ({
    mode: 'production',
    devtool: 'source-map',
    output: {
      filename: `main.[contenthash:${length}].js`,
      sourceMapFilename: `[file].[contenthash:${length}].map`,
      hashDigest,
    },
    optimization: { minimize: false, realContentHash: true },
    plugins: [new TestPlugin(length, mixed)],
  })),
);
