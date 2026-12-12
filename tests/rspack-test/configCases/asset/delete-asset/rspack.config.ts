import { defineConfig } from '@rspack/cli';
import type { Compiler } from '@rspack/core';
import { Compilation, BannerPlugin, sources } from '@rspack/core';
import MinimizerPlugin from 'minimizer-webpack-plugin';

export default defineConfig({
  optimization: {
    minimize: true,
    minimizer: [
      new MinimizerPlugin({
        extractComments: {
          filename: 'LICENSES.txt',
        },
      }),
    ],
    chunkIds: 'named',
  },
  devtool: 'source-map',
  plugins: [
    new BannerPlugin({
      banner: 'Test',
    }),
    (compiler: Compiler) => {
      compiler.hooks.compilation.tap('Test', (compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'Test',
            stage: Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
          },
          () => {
            // Warm the chunk file index before the devtool stage attaches source maps.
            const temporarySource = new sources.RawSource('');
            for (let i = 0; i < 64; i++) {
              compilation.emitAsset('temporary.txt', temporarySource);
              compilation.deleteAsset('temporary.txt');
            }

            const chunk = [...compilation.chunks].find((chunk) =>
              chunk.files.has('chunk2_js.bundle0.js'),
            );
            expect(chunk).toBeDefined();
            compilation.deleteAsset('chunk2_js.bundle0.js');
            expect(chunk?.files.has('chunk2_js.bundle0.js')).toBe(false);
          },
        );
        compilation.hooks.processAssets.tap(
          {
            name: 'Test',
            stage: Compilation.PROCESS_ASSETS_STAGE_ANALYSE,
          },
          () => {
            const chunk = [...compilation.chunks].find((chunk) =>
              chunk.files.has('chunk_js.bundle0.js'),
            );
            expect(chunk?.auxiliaryFiles.has('chunk_js.bundle0.js.map')).toBe(
              true,
            );
            expect(compilation.getAsset('chunk_js.bundle0.js')).not.toBe(
              undefined,
            );
            expect(compilation.getAsset('chunk_js.bundle0.js.map')).not.toBe(
              undefined,
            );
            expect(compilation.getAsset('LICENSES.txt')).not.toBe(undefined);
            // TODO: minimizer-webpack-plugin should set related info
            compilation.updateAsset(
              'chunk_js.bundle0.js',
              compilation.assets['chunk_js.bundle0.js'],
              {
                related: {
                  // @ts-expect-error Custom related asset keys are not exposed in Rspack types yet.
                  license: 'LICENSES.txt',
                },
              },
            );
            compilation.updateAsset(
              'bundle0.js',
              compilation.assets['bundle0.js'],
              {
                related: {
                  // @ts-expect-error Custom related asset keys are not exposed in Rspack types yet.
                  license: 'LICENSES.txt',
                },
              },
            );
            compilation.deleteAsset('chunk_js.bundle0.js');
            expect(chunk?.files.has('chunk_js.bundle0.js')).toBe(false);
            expect(chunk?.auxiliaryFiles.has('chunk_js.bundle0.js.map')).toBe(
              false,
            );
            expect(compilation.getAsset('chunk_js.bundle0.js')).toBe(undefined);
            expect(compilation.getAsset('chunk_js.bundle0.js.map')).toBe(
              undefined,
            );
            expect(compilation.getAsset('chunk2_js.bundle0.js')).toBe(
              undefined,
            );
            expect(compilation.getAsset('chunk2_js.bundle0.js.map')).toBe(
              undefined,
            );
            expect(compilation.getAsset('LICENSES.txt')).not.toBe(undefined);
          },
        );
      });
    },
  ],
});
