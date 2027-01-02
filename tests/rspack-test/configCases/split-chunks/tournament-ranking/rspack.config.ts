import assert from 'node:assert/strict';
import { defineConfig, definePlugin } from '@rspack/cli';
import { experiments } from '@rspack/core';
import { createModules } from '../intersections-min-size/modules.ts';

// AB starts with three modules. Once ABC wins, AB has just one and
// AD has two. Only one pair can use A's last available request.
// Repeat with independent entries to keep several ranking paths live.
const count = 24;
const entries: Record<string, number[]> = {};
for (let i = 0; i < count; i++) {
  const first = 5 * i;
  const abc = [first, first + 1];
  const ab = [...abc, first + 2];
  const ad = [first + 3, first + 4];
  entries[`a${i}`] = [...ab, ...ad];
  entries[`b${i}`] = ab;
  entries[`c${i}`] = abc;
  entries[`d${i}`] = ad;
}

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
      minChunks: 2,
      minSize: 0,
      dedupDepth: 0,
      cacheGroups: {
        default: false,
        defaultVendors: false,
        shared: { maxInitialRequests: 3 },
        // These groups share A0 but only contain an AD0 module. When
        // A0B0C0 wins, cleanup runs in parallel and only A0B0 loses rank.
        ...Object.fromEntries(
          Array.from({ length: 1024 }, (_, i) => [
            `overlap-${i}`,
            { test: /[\\/]m3\.js$/, maxInitialRequests: 3 },
          ]),
        ),
      },
    },
  },
  plugins: [
    new experiments.VirtualModulesPlugin(createModules(count * 5, entries)),
    definePlugin({
      apply(compiler) {
        compiler.hooks.done.tap('CheckPairRanking', ({ compilation }) => {
          const chunks = (entry: string) => {
            const group = compilation.entrypoints.get(entry);
            assert.ok(group);
            return group.chunks;
          };
          for (let i = 0; i < count; i++) {
            const a = chunks(`a${i}`);
            const b = chunks(`b${i}`);
            const c = chunks(`c${i}`);
            const d = chunks(`d${i}`);
            const ab = a.filter((chunk) => b.includes(chunk));
            assert.equal(ab.length, 1);
            assert.ok(c.includes(ab[0]));
            assert.equal(a.filter((chunk) => d.includes(chunk)).length, 1);
          }
        });
      },
    }),
  ],
});
