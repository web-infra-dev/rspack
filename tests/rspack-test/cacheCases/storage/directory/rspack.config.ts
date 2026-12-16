import { defineConfig, definePlugin } from '@rspack/cli';
import type { PersistentCacheOptions } from '@rspack/core';
import path from 'node:path';
import fs from 'node:fs/promises';

const cacheDir = path.join(import.meta.dirname, 'node_modules/.cache/test');
const cacheLocation = path.join(cacheDir, 'nested', 'test-cache');

export default defineConfig({
  context: import.meta.dirname,
  cache: {
    type: 'persistent',
    name: 'test-cache',
    maxAge: Infinity,
    portable: true,
    storage: {
      type: 'filesystem',
      directory: cacheDir,
      location: cacheLocation,
    },
  },
  plugins: [
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tapPromise('Test Plugin', async function () {
          const cache = compiler.options.cache as PersistentCacheOptions;
          expect(cache.name).toBe('test-cache');
          expect(cache.maxAge).toBe(Infinity);
          expect(cache.portable).toBe(true);
          expect(cache.storage?.directory).toBe(cacheDir);
          expect(cache.storage?.location).toBe(cacheLocation);
          const stat = await fs.stat(cacheLocation);
          expect(stat.isDirectory()).toBeTruthy();
        });
      },
    }),
  ],
});
