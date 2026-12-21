import { setTimeout } from 'node:timers/promises';
import { defineConfig, definePlugin } from '@rspack/cli';

let buildIndex = 0;

export default defineConfig({
  cache: { type: 'persistent', maxAge: 1 },
  plugins: [
    definePlugin((compiler) => {
      if (buildIndex === 1) {
        // Allow maxAge plus one access window to elapse before the second build.
        compiler.hooks.beforeRun.tapPromise('MaxAge', () => setTimeout(1200));
      }
      compiler.hooks.done.tap('MaxAge', (stats) => {
        const { cacheInfo } = stats.toJson({ all: false, cacheInfo: true });
        const { hits, misses } = cacheInfo!['|Compilation/modules'];
        expect(hits).toBe([0, 2, 2][buildIndex]);
        expect(misses).toBe([3, 0, 1][buildIndex]);
        buildIndex++;
      });
    }),
  ],
});
