import { defineConfig } from '@rspack/cli';

export default defineConfig([
  {
    name: 'no-async-css',
    mode: 'production',
    target: 'web',
    devtool: false,
    entry: {
      main: './entry-no-async-css.js',
    },
    output: {
      filename: '[name].no-async-css.js',
      chunkFilename: '[name].no-async-css.chunk.js',
      cssFilename: '[name].no-async-css.css',
      cssChunkFilename: '[name].no-async-css.chunk.css',
      publicPath: 'https://test.cases/path/',
      chunkLoadingGlobal: 'noAsyncCssChunks',
    },
    module: {
      rules: [{ test: /\.css$/, type: 'css' }],
    },
    optimization: {
      chunkIds: 'named',
      minimize: false,
    },
  },
  {
    name: 'with-async-css',
    mode: 'production',
    target: 'web',
    devtool: false,
    entry: {
      main: './entry-with-async-css.js',
    },
    output: {
      filename: '[name].with-async-css.js',
      chunkFilename: '[name].with-async-css.chunk.js',
      cssFilename: '[name].with-async-css.css',
      cssChunkFilename: '[name].with-async-css.chunk.css',
      publicPath: 'https://test.cases/path/',
      chunkLoadingGlobal: 'withAsyncCssChunks',
    },
    module: {
      rules: [{ test: /\.css$/, type: 'css' }],
    },
    optimization: {
      chunkIds: 'named',
      minimize: false,
    },
  },
]);
