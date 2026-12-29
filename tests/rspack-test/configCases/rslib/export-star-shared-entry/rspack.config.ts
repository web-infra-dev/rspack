import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  entry: {
    index: { import: './index.js', filename: 'nested/index.mjs' },
    other: './other.js',
  },
  output: {
    module: true,
    library: { type: 'modern-module' },
    filename: '[name].mjs',
    chunkFilename: '[name].mjs',
  },
  externalsType: 'modern-module',
  externals: {
    'node:events': 'node:events',
    'relative-external': './other.mjs?path=x/../y#part/a/../b',
  },
  optimization: {
    minimize: false,
    concatenateModules: false,
    splitChunks: {
      chunks: 'all',
      cacheGroups: {
        shared: { test: /index\.js$/, name: 'shared', enforce: true },
      },
    },
  },
  plugins: [new rspack.experiments.RslibPlugin({ interceptApiPlugin: true })],
});
