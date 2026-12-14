import { defineConfig, definePlugin } from '@rspack/cli';
import { rspack } from '@rspack/core';

const PLUGIN_NAME = 'rspack.SwcJsMinimizerRspackPlugin';

const expected = [
  { hits: 0, misses: 2 },
  { hits: 2, misses: 0 },
  { hits: 2, misses: 0 },
  // Only the async chunk is unchanged after each entry update.
  { hits: 1, misses: 1 },
  { hits: 1, misses: 1 },
  // HMR also emits a hot-update asset.
  { hits: 1, misses: 2 },
];
let updateIndex = 0;

export default defineConfig({
  context: import.meta.dirname,
  mode: 'production',
  output: {
    chunkFilename: '[id].chunk.js',
  },
  optimization: {
    minimize: true,
    minimizer: [new rspack.SwcJsMinimizerRspackPlugin()],
  },
  cache: {
    type: 'persistent',
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('MinimizePersistentCacheTest', (stats) => {
          const { assets, cacheInfo } = stats.toJson({
            all: false,
            assets: true,
            cacheInfo: true,
          });

          const jsAssets = assets!.filter((a) => a.name?.endsWith('.js'));
          for (const asset of jsAssets) {
            expect(asset.info.minimized).toBe(true);
          }

          const counts = cacheInfo?.[`${compiler.compilerPath}|${PLUGIN_NAME}`];
          expect(counts).toMatchObject(expected[updateIndex]);
          updateIndex++;
        });
      },
    }),
  ],
});
