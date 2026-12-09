import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

const {
  experiments: { RstestPlugin },
} = rspack;

const createPlugin = () =>
  new RstestPlugin({
    // Deliberately keep `injectModulePathName: false` to verify that
    // `importMetaPathName: true` alone registers the parser plugin.
    injectModulePathName: false,
    hoistMockModule: false,
    importMetaPathName: true,
    manualMockRoot: path.resolve(import.meta.dirname, '__mocks__'),
  });

export default defineConfig([
  {
    entry: './src/index.js',
    target: 'node',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: {
      filename: 'esm.mjs',
      module: true,
      chunkFormat: 'module',
      library: {
        type: 'module',
      },
    },
    optimization: {
      concatenateModules: false,
      minimize: false,
    },
    plugins: [createPlugin()],
  },
  {
    entry: './src/index.js',
    target: 'node',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: {
      filename: 'esmConcat.mjs',
      module: true,
      chunkFormat: 'module',
      library: {
        type: 'module',
      },
    },
    optimization: {
      concatenateModules: true,
      minimize: false,
    },
    plugins: [createPlugin()],
  },
  {
    entry: './src/index.js',
    target: 'node',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: {
      filename: 'cjs.js',
      library: {
        type: 'commonjs2',
      },
    },
    optimization: {
      concatenateModules: false,
      minimize: false,
    },
    plugins: [createPlugin()],
  },
  {
    entry: {
      main: './index.js',
    },
    output: {
      filename: '[name].js',
    },
    externalsPresets: {
      node: true,
    },
  },
]);
