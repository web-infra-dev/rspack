import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  cache: true,
  incremental: false,
  entry: { index: { import: './index.js', filename: 'index.mjs' } },
  output: {
    module: true,
    library: { type: 'modern-module' },
    filename: 'chunks/[chunkhash]/[name].mjs',
  },
  externalsType: 'modern-module',
  externals: { 'external-pkg': './side.mjs' },
  optimization: {
    minimize: false,
    chunkIds: 'named',
    splitChunks: {
      chunks: 'all',
      cacheGroups: {
        shared: { test: /index\.js$/, name: 'shared', enforce: true },
      },
    },
  },
  plugins: [new rspack.experiments.RslibPlugin()],
});
