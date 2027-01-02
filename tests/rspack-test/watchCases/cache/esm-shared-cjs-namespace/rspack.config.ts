import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  cache: true,
  entry: {
    main: './main.mjs',
    other: { import: './other.mjs', dependOn: 'main' },
    a: { import: './reader.mjs?a', dependOn: 'main' },
    b: { import: './reader.mjs?b', dependOn: 'main' },
  },
  output: {
    module: true,
    library: { type: 'modern-module' },
    filename: '[name].mjs',
  },
  optimization: { runtimeChunk: 'single' },
});
