import { defineConfig } from '@rspack/cli';
import { resolve } from 'node:path';
import { container } from '@rspack/core';

const { ModuleFederationPlugin } = container;

export default defineConfig({
  entry: './index.js',
  output: {
    publicPath: 'PUBLIC_PATH',
    chunkFilename: '[id].js',
  },
  resolve: {
    alias: {
      './plugin.js$': resolve(import.meta.dirname, 'runtime-plugin.js'),
      'local-provided': resolve(import.meta.dirname, 'local-provided/index.js'),
    },
  },
  target: 'async-node',
  plugins: [
    new ModuleFederationPlugin({
      name: 'tree_shaking_shared_provide_only',
      filename: 'remoteEntry.js',
      library: {
        type: 'commonjs-module',
        name: 'tree_shaking_shared_provide_only',
      },
      runtimePlugins: ['./plugin.js'],
      shared: {
        'provided-only': {
          import: './node_modules/provided-only/index.js',
          requiredVersion: '*',
          version: '2.3.4',
          treeShaking: {
            mode: 'runtime-infer',
          },
        },
        'local-provided': {
          shareKey: 'provided_only',
          import: './local-provided/index.js',
          requiredVersion: '*',
          version: '2.3.4',
          treeShaking: {
            mode: 'runtime-infer',
          },
        },
      },
    }),
  ],
});
