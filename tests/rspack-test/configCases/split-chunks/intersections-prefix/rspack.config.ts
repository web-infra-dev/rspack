import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';
import { createModules } from '../intersections-min-size/modules.ts';

// More than 128 distinct module chunk sets, spread over several bitmap words.
const groups = 40;
const entries: Record<string, number[]> = {};
for (let i = 0; i < groups; i++) {
  const x = 4 * i;
  const shared = [x, x + 1, x + 2, x + 3];
  // In even groups the exact {a, b} suffix is already an original set.
  if (i % 2 === 0) shared.push(4 * groups + i / 2);
  entries[`a${i}`] = entries[`b${i}`] = shared;
  entries[`p${i}`] = [x, x + 1, x + 2];
  entries[`q${i}`] = [x, x + 1, x + 3];
  if (i % 4 < 2) {
    // The first two modules have the same set. Three sets share {a, b}.
    entries[`r${i}`] = [x + 2, x + 3];
  } else {
    // Each module omits a different extra chunk. Any three still share
    // one extra, so only two first-round results can yield {a, b} in round 2.
    entries[`r${i}`] = [x, x + 2, x + 3];
    entries[`s${i}`] = [x + 1, x + 2, x + 3];
  }
}
const modules = createModules(4 * groups + groups / 2, entries);
const entry = Object.fromEntries(
  Object.keys(entries).map((name) => [name, `./${name}`]),
);

export default [1, 2].map((dedupDepth) =>
  defineConfig({
    mode: 'production',
    target: 'node',
    entry,
    output: { filename: `[name]-${dedupDepth}.js` },
    optimization: {
      minimize: false,
      concatenateModules: false,
      splitChunks: {
        chunks: 'all',
        dedupDepth,
        // Only the intersection supported by all four modules qualifies.
        minSize: 4 * modules['m0.js'].length,
        minSizeReduction: 0,
        maxInitialRequests: Infinity,
        cacheGroups: {
          default: false,
          defaultVendors: false,
          shared: { test: /[\\/]m\d+\.js$/, minChunks: 2 },
        },
      },
    },
    plugins: [
      new experiments.VirtualModulesPlugin(modules),
      definePlugin({
        apply(compiler) {
          compiler.hooks.done.tap('CheckPrefixIntersections', (stats) => {
            const { entrypoints } = stats.compilation;
            for (let i = 0; i < groups; i++) {
              const a = entrypoints.get(`a${i}`)!.chunks;
              const b = entrypoints.get(`b${i}`)!.chunks;
              const common = a.filter((chunk) => b.includes(chunk));
              const extracted = i % 2 === 0 || dedupDepth === 2;
              assert.equal(common.length, extracted ? 1 : 0, `group ${i}`);
            }
          });
        },
      }),
    ],
  }),
);
