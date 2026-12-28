import { defineConfig } from '@rspack/cli';
import { type Compiler, rspack } from '@rspack/core';

const short = 'aabbccdd';
const long = `${short}eeff`;
// The hash starts at byte 13 of a 16-byte block that starts inside an emoji.
const prefix = `_${'前😀'.repeat(1024)}${'x'.repeat(12)}`;
const suffix = '后🌐'.repeat(1024);

export default defineConfig(
  ['hex', 'large', 'empty', 6, 7].map((scenario) => ({
    mode: 'production',
    entry: {},
    devtool: false,
    optimization: { minimize: false, realContentHash: true },
    plugins: [
      {
        apply(compiler: Compiler) {
          compiler.hooks.thisCompilation.tap('Test', (compilation) => {
            const { RawSource } = compiler.webpack.sources;
            const replacements = new Map([[short, 'short']]);
            // Exercise the hex prefix scan with a large, mixed-length dictionary.
            for (const digit of '0123456789abcdef') {
              for (let length = 8; length <= 12; length++) {
                replacements.set(digit.repeat(length), 'unused');
              }
            }
            const tiny =
              typeof scenario === 'number'
                ? short.slice(0, scenario)
                : undefined;
            if (tiny) replacements.set(tiny, 'tiny');
            if (scenario === 'large') {
              // Cross the 128 KiB DFA limit while keeping the shared trie small.
              for (let i = 0; i < 128; i++) {
                replacements.set(i.toString(16).padStart(1024, '0'), 'unused');
              }
            }
            if (scenario === 'empty') {
              // After the shared UTF-8 prefix of 😄 and 😀, the first empty
              // match is inside 😀 and must be ignored during replacement.
              replacements.set('😄', 'unused');
              replacements.set('', '');
            }
            rspack.optimize.RealContentHashPlugin.getCompilationHooks(
              compilation,
            ).updateHash.tap('Test', (assets, hash) => {
              if (hash !== long) return replacements.get(hash);
              // Hash the table with its own hash removed and the reference updated.
              expect(assets[0].toString()).toBe(`${prefix}short:${suffix}`);
              return 'long';
            });
            compilation.hooks.processAssets.tap(
              {
                name: 'Test',
                stage: rspack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONS,
              },
              () => {
                compilation.emitAsset('hashes.txt', new RawSource(''), {
                  contenthash: [...replacements.keys()],
                });
                // A false candidate at byte zero, then a longer match across
                // the first search boundary and another after a long gap.
                compilation.emitAsset(
                  'regions.txt',
                  new RawSource(
                    `12345678${'x'.repeat(244)}${long}${prefix}${short}`,
                  ),
                );
                compilation.emitAsset(
                  'single.txt',
                  // The last five bytes of the match are in the partial tail.
                  new RawSource(`${prefix}${short}`),
                );
                compilation.emitAsset(
                  'cross-block.txt',
                  // The only hex run spans two full blocks, split after three bytes.
                  new RawSource(`${prefix}${short}${suffix}`),
                );
                if (tiny) {
                  compilation.emitAsset(
                    'tiny.txt',
                    new RawSource(`${prefix}${tiny}${suffix}`),
                  );
                }
                compilation.emitAsset(
                  'table.txt',
                  new RawSource(`${prefix}${long}${short}:${long}${suffix}`),
                  { contenthash: long },
                );
              },
            );
            compilation.hooks.processAssets.tap(
              {
                name: 'Test',
                stage: rspack.Compilation.PROCESS_ASSETS_STAGE_REPORT,
              },
              () => {
                expect(
                  compilation.getAsset('regions.txt')?.source.source(),
                ).toBe(`12345678${'x'.repeat(244)}long${prefix}short`);
                expect(
                  compilation.getAsset('single.txt')?.source.source(),
                ).toBe(`${prefix}short`);
                expect(
                  compilation.getAsset('cross-block.txt')?.source.source(),
                ).toBe(`${prefix}short${suffix}`);
                if (tiny) {
                  expect(
                    compilation.getAsset('tiny.txt')?.source.source(),
                  ).toBe(`${prefix}tiny${suffix}`);
                }
                expect(compilation.getAsset('table.txt')?.source.source()).toBe(
                  `${prefix}longshort:long${suffix}`,
                );
              },
            );
          });
        },
      },
    ],
  })),
);
