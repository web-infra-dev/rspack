import { setTimeout } from 'node:timers/promises';
import { defineConfig, definePlugin } from '@rspack/cli';

let generation = 0;

export default defineConfig({
  mode: 'none',
  cache: { type: 'persistent', maxAge: 1, maxMemoryGenerations: 0 },
  module: {
    rules: [
      { test: /cold\.js$/, use: [{ loader: './loader.mjs', cache: true }] },
    ],
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        const current = generation++;
        if (current === 1) {
          // Wait until the first compiler has closed and its three half-second
          // windows have elapsed. Only the unused module should be collected.
          compiler.hooks.beforeRun.tapPromise('MaxAge', () => setTimeout(1600));
        }
        compiler.hooks.done.tap('MaxAge', (stats) => {
          const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
          const modules = cacheInfo!['|Compilation/modules'];
          // index.js and hot.js stay live. The restored import of cold.js
          // must miss even though its source and etag have not changed.
          expect(modules.reused).toBe(current === 0 ? 0 : 2);
          expect(modules.misses).toBe([4, 0, 1][current]);
          // The separate loader cache has no pending stores in the middle build.
          if (current === 2) expect(cacheInfo!['|LoaderRunner'].misses).toBe(1);
        });
      },
    }),
  ],
});
