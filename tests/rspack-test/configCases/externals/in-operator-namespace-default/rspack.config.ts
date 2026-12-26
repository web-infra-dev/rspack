import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  entry: { main: './index.js' },
  output: {
    module: true,
    library: { type: 'module' },
    filename: '[name].mjs',
    chunkFormat: 'module',
  },
  externalsType: 'module',
  externals: { fs: { module: 'fs', interop: 'default' } },
  optimization: {
    concatenateModules: true,
    usedExports: true,
  },
});
