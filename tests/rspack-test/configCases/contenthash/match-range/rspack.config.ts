import { defineConfig } from '@rspack/cli';
import { type Compiler, rspack } from '@rspack/core';

const short = 'aabbccdd';
const long = `${short}eeff`;
const prefix = '前😀'.repeat(1024);
const suffix = '后🌐'.repeat(1024);

export default defineConfig(
  [false, true].map((withEmptyHash) => ({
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
            if (withEmptyHash) {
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
                compilation.emitAsset(
                  'single.txt',
                  new RawSource(`😀${short}`),
                );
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
                  compilation.getAsset('single.txt')?.source.source(),
                ).toBe('😀short');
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
