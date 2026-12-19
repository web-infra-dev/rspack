import { createHash } from 'node:crypto';
import { defineConfig } from '@rspack/cli';
import { Compilation, type Compiler } from '@rspack/core';

const hash = 'a'.repeat(16);
const filename = `a${hash}.js`;
const stage = Compilation.PROCESS_ASSETS_STAGE_DEV_TOOLING;

export default defineConfig({
  mode: 'production',
  devtool: 'source-map',
  entry: './index.js',
  output: {
    filename,
    sourceMapFilename: '[name]-[contenthash:16].map',
    hashFunction: 'sha256',
    hashDigest: 'hex',
  },
  optimization: { minimize: false, realContentHash: true },
  plugins: [
    {
      apply(compiler: Compiler) {
        compiler.hooks.thisCompilation.tap('Test', (compilation) => {
          // The hash occurs at offsets 0 and 1, not just at its intended offset 1.
          compilation.hooks.processAssets.tap(
            { name: 'Test', stage: stage - 1 },
            () => {
              compilation.updateAsset(filename, (source) => source, {
                contenthash: hash,
              });
            },
          );
          compilation.hooks.processAssets.tap(
            { name: 'Test', stage: stage + 1 },
            (assets) => {
              const name = Object.keys(assets).find((key) =>
                key.endsWith('.map'),
              )!;
              const raw = assets[name].source();
              const digest = createHash('sha256').update(raw).digest('hex');
              expect(name).toBe(`a${hash}-${digest.slice(0, 16)}.map`);
            },
          );
        });
      },
    },
  ],
});
