import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import { type Configuration, rspack } from '@rspack/core';

const {
  experiments: { RstestPlugin },
} = rspack;

const createBundleConfig = (format: 'esm' | 'cjs'): Configuration => {
  const isEsm = format === 'esm';
  return {
    entry: './src/index.js',
    target: 'node',
    node: {
      __dirname: false,
      __filename: false,
    },
    output: isEsm
      ? {
          filename: 'esm.mjs',
          module: true,
          chunkFormat: 'module',
          library: { type: 'module' },
        }
      : {
          filename: 'cjs.js',
          library: { type: 'commonjs2' },
        },
    optimization: {
      concatenateModules: isEsm,
      minimize: false,
    },
    plugins: [
      new RstestPlugin({
        // Keep `injectModulePathName: false` to verify `importMetaPathName: true`
        // alone registers the parser plugin.
        injectModulePathName: false,
        hoistMockModule: false,
        importMetaPathName: true,
        manualMockRoot: path.resolve(import.meta.dirname, '__mocks__'),
      }),
    ],
  };
};

export default defineConfig([
  createBundleConfig('esm'),
  createBundleConfig('cjs'),
  {
    entry: { main: './index.js' },
    output: { filename: '[name].js' },
    externalsPresets: { node: true },
  },
]);
