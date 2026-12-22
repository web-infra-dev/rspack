import { defineConfig } from '@rspack/cli';
import { experiments, sharing } from '@rspack/core';

// Enter both sides of a cycle and skip it at every third site across 64 bits.
const loaders = Array.from({ length: 67 }, (_, i) => {
  const name = ['tiny', 'left', 'right'][i % 3];
  return `() => import(/* webpackChunkName: "items" */ "./${name}")`;
});

export default defineConfig({
  target: 'node',
  optimization: {
    chunkIds: 'named',
    splitChunks: {
      cacheGroups: {
        left: { test: /left\.js$/, name: 'left', enforce: true },
        right: { test: /right\.js$/, name: 'right', enforce: true },
      },
    },
  },
  plugins: [
    new experiments.VirtualModulesPlugin({
      'loaders.js': `export default [${loaders.join(',')}];`,
      'tiny.js': 'export const value = 0;',
      'left.js': 'exports.value = 1; require("./right");',
      'right.js': 'exports.value = 2; require("./left");',
      'fallback.js': 'export const value = require("./right").value;',
    }),
    new sharing.ConsumeSharedPlugin({
      consumes: { demo: { import: './fallback', requiredVersion: false } },
    }),
  ],
});
