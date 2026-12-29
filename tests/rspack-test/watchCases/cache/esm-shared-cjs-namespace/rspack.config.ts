import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  cache: true,
  entry: {
    main: './main.mjs',
    other: { import: './other.mjs', dependOn: 'main' },
  },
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
