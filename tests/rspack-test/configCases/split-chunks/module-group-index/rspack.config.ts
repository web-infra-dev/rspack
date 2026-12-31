import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';
import { createModules } from '../intersections-min-size/modules.ts';

// Each triple produces two overlapping candidates. Extracting the three-way
// share leaves either one or two modules in the pair. Only two pass minSize.
// Repeat to exercise both invalidations and winners moving into vacated slots.
const count = 24;
const entries: Record<string, number[]> = {};
for (let i = 0; i < count; i++) {
  const first = 4 * i;
  const common = [first, first + 1];
  const pair = [...common, first + 2];
  if (i % 2 === 0) pair.push(first + 3);
  entries[`a${i}`] = entries[`b${i}`] = pair;
  entries[`c${i}`] = common;
}
const modules = createModules(count * 4, entries);

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry: Object.fromEntries(
    Object.keys(entries).map((key) => [key, `./${key}`]),
  ),
  output: { filename: '[name].js' },
  optimization: {
    minimize: false,
    concatenateModules: false,
    splitChunks: {
      chunks: 'all',
      dedupDepth: 0,
      minChunks: 2,
      minSize: 2 * modules['m0.js'].length,
      maxInitialRequests: Infinity,
      cacheGroups: { defaultVendors: false },
    },
  },
  plugins: [
    new experiments.VirtualModulesPlugin(modules),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('CheckSharedChunks', ({ compilation }) => {
          const chunks = (name: string) => {
            const entry = compilation.entrypoints.get(name);
            assert.ok(entry);
            return entry.chunks;
          };
          for (let i = 0; i < count; i++) {
            const a = chunks(`a${i}`);
            const b = chunks(`b${i}`);
            const c = chunks(`c${i}`);
            const shared = a.filter((chunk) => b.includes(chunk));
            assert.equal(shared.length, i % 2 === 0 ? 2 : 1);
            assert.equal(shared.filter((chunk) => c.includes(chunk)).length, 1);
          }
        });
      },
    }),
  ],
});
