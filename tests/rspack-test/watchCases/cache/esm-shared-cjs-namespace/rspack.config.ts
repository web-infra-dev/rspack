import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  cache: true,
  incremental: false,
  entry: { main: './main.mjs', other: './other.mjs' },
  output: {
    module: true,
    library: { type: 'modern-module' },
    filename: '[name].mjs',
  },
  optimization: {
    minimize: false,
    runtimeChunk: 'single',
    chunkIds: 'named',
    moduleIds: 'named',
  },
});
