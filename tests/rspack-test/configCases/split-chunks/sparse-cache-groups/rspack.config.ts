import { defineConfig } from '@rspack/cli';
import { experiments } from '@rspack/core';
import { createModules } from '../intersections-min-size/modules.ts';

// m4 adds the CD subset, so each matching JS module contributes to
// both CD and CDE. The batch must include the module that crosses the
// row budget as well as those on either side of it.
const shared = [0, 1, 2, 3];
const modules = createModules(5, {
  c: [...shared, 4],
  d: [...shared, 4],
  e: shared,
});
modules['b.js'] = "require('./one.txt'); require('./two.txt');";
modules['c.js'] += "\nrequire('./one.txt');";
modules['one.txt'] = 'ab';
modules['two.txt'] = 'cd';
// These match the asset test but fail minChunks.
for (const name of ['c', 'd', 'e']) {
  modules[`${name}.txt`] = name;
  modules[`${name}.js`] += `\nrequire('./${name}.txt');`;
}

export default defineConfig({
  mode: 'development',
  target: 'node',
  entry: { bundle0: './index', b: './b', c: './c', d: './d', e: './e' },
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
        // Each shared asset contributes 38.68 bytes. Only the subset
        // shared by bundle0 and b contains both and reaches minSize.
        assets: { test: /\.txt$/, minSize: 77 },
        shared: { test: /[\\/]m[0-3]\.js$/ },
      },
    },
  },
  plugins: [new experiments.VirtualModulesPlugin(modules)],
});
