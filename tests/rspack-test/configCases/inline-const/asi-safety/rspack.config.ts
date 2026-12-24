import { defineConfig } from '@rspack/cli';

export default defineConfig([
  {
    mode: 'production',
    entry: './index.mjs',
    output: { filename: 'bundle.0.js' },
    optimization: {
      concatenateModules: true,
      inlineExports: true,
      minimize: false,
    },
  },
  {
    mode: 'production',
    entry: './index.mjs',
    output: { filename: 'bundle.1.js' },
    optimization: {
      concatenateModules: false,
      inlineExports: true,
      minimize: false,
    },
  },
  {
    mode: 'production',
    entry: './index.mjs',
    output: { filename: 'bundle.2.js' },
    optimization: {
      concatenateModules: true,
      inlineExports: true,
      minimize: true,
    },
  },
  {
    mode: 'production',
    entry: './esm-only.mjs',
    output: {
      filename: 'bundle.3.mjs',
      module: true,
      library: { type: 'modern-module' },
    },
    optimization: {
      inlineExports: true,
      minimize: false,
      runtimeChunk: false,
    },
  },
]);
