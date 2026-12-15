import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, definePlugin } from '@rspack/cli';
import type { Compiler, PersistentCacheOptions } from '@rspack/core';

const steps = [
  { name: 'reopen', version: 'third', rule: true, runs: 1 },
  // An empty object shares the cache entry created by true.
  { name: 'loader-empty-object', version: 'third', rule: {}, runs: 1 },
  { name: 'loader-v1', version: 'third', rule: { version: 'v1' }, runs: 2 },
  {
    name: 'loader-v1-reopen',
    version: 'fourth',
    rule: { version: 'v1' },
    runs: 2,
  },
  { name: 'loader-v2', version: 'fourth', rule: { version: 'v2' }, runs: 3 },
  {
    name: 'loader-v1-again',
    version: 'fourth',
    rule: { version: 'v1' },
    runs: 4,
  },
];

// Keep references alive to check that close() releases the database before GC.
const closed: Compiler[] = [];
export default defineConfig({
  mode: 'production',
  incremental: false,
  optimization: { minimize: false },
  cache: {
    type: 'persistent',
    maxMemoryGenerations: 0,
    buildDependencies: [path.join(import.meta.dirname, 'config.js')],
  },
  snapshot: { buildDependencies: { timestamp: false, hash: true } },
  plugins: [
    definePlugin((compiler) => {
      const { name, version, rule, runs } = steps[closed.length];
      const cache = compiler.options.cache as PersistentCacheOptions;
      cache.name = name;
      cache.version = version;
      compiler.options.module.rules.push({
        test: /input\.js$/,
        use: [{ loader: './loader.mjs', cache: rule }],
      });
      compiler.hooks.done.tap('LoaderCacheVersion', () => {
        const counter = path.join(compiler.context, 'runs.txt');
        expect(fs.readFileSync(counter, 'utf8')).toBe('x'.repeat(runs));
      });
      compiler.hooks.shutdown.tap('LoaderCacheVersion', () => {
        closed.push(compiler);
      });
    }),
  ],
});
