import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';
import { createModules } from '../intersections-min-size/modules.ts';

const shared = [0, 1, 2, 3, 4, 5, 6, 7];
const modules = createModules(shared.length, { c: shared, d: shared });
modules['b.js'] = "require('./one.txt'); require('./two.txt');";
modules['c.js'] += "\nrequire('./one.txt');";
modules['one.txt'] = 'ab';
modules['two.txt'] = 'cd';

export default defineConfig({
  mode: 'development',
  target: 'node',
  entry: { bundle0: './index', b: './b', c: './c', d: './d' },
  output: { filename: '[name].js' },
  module: { rules: [{ test: /\.txt$/, type: 'asset/inline' }] },
  optimization: {
    splitChunks: {
      chunks: 'all',
      usedExports: false,
      dedupDepth: 0,
      minChunks: 2,
      minSize: 0,
      cacheGroups: {
        default: false,
        defaultVendors: false,
        empty: { test: /\.missing$/ },
        // Each inline asset contributes 38.68 bytes. Only the subset
        // shared by bundle0 and b contains both and reaches minSize.
        assets: { test: /\.txt$/, minSize: 77 },
        shared: { test: /[\\/]m\d+\.js$/ },
      },
    },
  },
  plugins: [new experiments.VirtualModulesPlugin(modules)],
});
