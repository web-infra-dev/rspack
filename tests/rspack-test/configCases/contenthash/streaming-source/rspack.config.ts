import { readFileSync } from 'node:fs';
import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack, type Compiler } from '@rspack/core';

const oldHash = 'aabbccdd';
const content = `😀:${oldHash}:end`;
// Exercise escapes at byte 63, across UTF-8 boundaries, and in the last partial block.
const original =
  'x'.repeat(63) +
  '"😀\\' +
  String.fromCharCode(...Array.from({ length: 32 }, (_, i) => i)) +
  oldHash;
// Start the first search window at byte zero. The second hash straddles
// its 16 KiB boundary. The control at byte 63 expands without creating a hash.
const quoted =
  oldHash +
  'x'.repeat(55) +
  '\u0003' +
  'x'.repeat(16 * 1024 - 64 - 4) +
  oldHash +
  '😀"\\\n'.repeat(16) +
  oldHash +
  '\r\t' +
  oldHash;
const tail = 'x'.repeat(25) + oldHash;
const binary = Buffer.concat([Buffer.from([0xff, 0]), Buffer.from(oldHash)]);

function digest(compiler: Compiler, value: string | Buffer) {
  const hash = compiler.webpack.util.createHash(
    compiler.options.output.hashFunction ?? 'xxhash64',
  );
  hash.update(Buffer.isBuffer(value) ? value : Buffer.from(value));
  return hash.digest('hex').slice(0, 8);
}

class TestPlugin {
  private readonly overrideHash: boolean;

  constructor(overrideHash: boolean) {
    this.overrideHash = overrideHash;
  }

  apply(compiler: Compiler) {
    // Cross the 256 KiB threshold. Each 6-byte group in the second entry
    // escapes to 16 bytes, filling the worker's 2x buffer before the hash.
    const sourcesContent = this.overrideHash
      ? [
          // Keep the direct match immediately before the escape-only match.
          'x'.repeat(128 * 1024 - 1 - oldHash.length) + oldHash + '\u0000abcd',
          '\u0000\u0000😀'.repeat(24 * 1024) + original,
        ]
      : [original];
    compiler.hooks.thisCompilation.tap('Test', (compilation) => {
      const { RawSource, SourceMapSource } = compiler.webpack.sources;
      let hookCalls = 0;
      if (this.overrideHash) {
        rspack.optimize.RealContentHashPlugin.getCompilationHooks(
          compilation,
        ).updateHash.tap('Test', (assets, hash) => {
          // This match exists only in the serialized JSON (\u0000abcd).
          if (hash === '0000abcd') return '0001abcd';
          if (hash !== oldHash) return;
          hookCalls++;
          expect(assets).toHaveLength(1);
          expect(Buffer.isBuffer(assets[0])).toBe(true);
          expect(assets[0].toString()).toBe('😀::end');
          return 'abcdef01';
        });
      }
      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
        },
        () => {
          const sourceMap = {
            version: 3,
            file: 'mapped.js',
            sources: ['original.js'],
            sourcesContent: [content],
            names: [],
            mappings: 'AAAA',
          };
          compilation.emitAsset(`one.${oldHash}.txt`, new RawSource(content), {
            contenthash: oldHash,
          });
          compilation.emitAsset(
            `two.${oldHash}.txt`,
            new SourceMapSource(content, 'mapped.js', sourceMap),
            { contenthash: oldHash },
          );
          compilation.emitAsset(
            'plain.txt',
            new SourceMapSource('unchanged', 'plain.js', sourceMap),
          );
          compilation.emitAsset(
            'escaped.js',
            new SourceMapSource('0;', 'escaped.js', {
              ...sourceMap,
              sources: this.overrideHash
                ? ['padding.js', 'original.js']
                : sourceMap.sources,
              sourcesContent,
            }),
          );
          // Exercise the hex prefix filter with a multi-pattern dictionary.
          const hashes = [...'0123456789abcdef'].map((c) => c.repeat(8));
          if (this.overrideHash) hashes.push('0000abcd');
          compilation.emitAsset('hashes.txt', new RawSource(''), {
            contenthash: hashes,
          });
          compilation.emitAsset(
            'quoted.js',
            new SourceMapSource('0;', 'quoted.js', {
              ...sourceMap,
              sources: ['quoted.js', 'tail.js'],
              sourcesContent: [quoted, tail],
            }),
          );
          compilation.emitAsset('binary.deadbeef.bin', new RawSource(binary), {
            contenthash: 'deadbeef',
          });
        },
      );
      compilation.hooks.processAssets.tap(
        {
          name: 'Test',
          stage: compiler.webpack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
        },
        () => {
          const hash = this.overrideHash
            ? 'abcdef01'
            : digest(compiler, '😀::end');
          for (const prefix of ['one', 'two']) {
            const asset = compilation.getAsset(`${prefix}.${hash}.txt`)!;
            expect(asset).toBeDefined();
            expect(asset.source.source()).toBe(`😀:${hash}:end`);
            expect(asset.source.map()).toBeNull();
          }
          expect(
            compilation.getAsset('plain.txt')!.source.map(),
          ).not.toBeNull();
          const binaryAsset = compilation.getAsset(
            `binary.${digest(compiler, binary)}.bin`,
          )!;
          expect(binaryAsset.source.buffer()).toEqual(binary);
          if (this.overrideHash) expect(hookCalls).toBe(1);
          if (compiler.options.devtool) {
            const asset = compilation
              .getAssets()
              .find((asset) => asset.name.startsWith('quoted.js.'))!;
            const size = asset.source.size();
            const bytes = asset.source.buffer();
            expect(size).toBe(bytes.length);
            expect(JSON.parse(bytes.toString()).sourcesContent).toEqual([
              quoted.replaceAll(oldHash, hash),
              tail.replace(oldHash, hash),
            ]);
            const map = compilation
              .getAssets()
              .find((asset) => asset.name.startsWith('escaped.js.'));
            expect(map!.source.buffer().toString()).toContain(
              JSON.stringify(
                sourcesContent.map((s) =>
                  s.replace(oldHash, hash).replace('\u0000abcd', '\u0001abcd'),
                ),
              ),
            );
          }
          for (const asset of compilation.getAssets()) {
            if (!asset.name.endsWith('.js')) continue;
            const mapName = asset.info.related?.sourceMap;
            if (mapName) {
              const mapAsset = compilation.getAsset(mapName as string)!;
              const map = JSON.parse(mapAsset.source.source().toString());
              const expectedFile =
                !this.overrideHash && asset.name.startsWith('main.')
                  ? 'main.xxxxxxxx.js'
                  : asset.name;
              expect(map.file).toBe(expectedFile);
              expect(map.mappings.length).toBeGreaterThan(0);
            }
          }
        },
      );
    });
    if (this.overrideHash) {
      compiler.hooks.afterEmit.tap('Test', (compilation) => {
        const map = compilation.getAsset('escaped.js.map')!;
        const emitted = readFileSync(path.join(compiler.outputPath, map.name));
        // The serial source and the emitted buffer must agree across the handoff.
        expect(emitted.equals(map.source.buffer())).toBe(true);
      });
    }
  }
}

export default defineConfig(
  (
    [
      { devtool: false, hashFunction: 'xxhash64', overrideHash: false },
      { devtool: 'source-map', hashFunction: 'sha256', overrideHash: false },
      { devtool: 'source-map', hashFunction: 'md4', overrideHash: true },
      {
        devtool: 'hidden-source-map',
        hashFunction: 'xxhash64',
        overrideHash: false,
      },
    ] as const
  ).map(({ devtool, hashFunction, overrideHash }) => ({
    mode: 'production',
    target: 'web',
    devtool,
    output: {
      filename: 'main.[contenthash:8].js',
      sourceMapFilename: overrideHash
        ? '[file].map'
        : '[file].[contenthash:8].map',
      hashFunction,
    },
    optimization: { minimize: false, realContentHash: true },
    plugins: [new TestPlugin(overrideHash)],
  })),
);
