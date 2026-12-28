import path from 'node:path';
import { defineConfig } from '@rspack/cli';
import type { Entry, RspackOptions } from '@rspack/core';

function config(name: string, entry: Entry): RspackOptions {
  return {
    mode: 'production',
    target: 'web',
    devtool: 'source-map',
    entry,
    output: {
      path: path.join(import.meta.dirname, 'dist', name),
      filename: '[contenthash].js',
      cssFilename: '[contenthash].css',
      sourceMapFilename: '[contenthash].map',
    },
    module: {
      rules: [{ test: /\.css$/, type: 'css/auto' }],
    },
    optimization: {
      chunkIds: 'natural',
      realContentHash: true,
      minimize: false,
    },
  };
}

export default defineConfig([
  config('before', { main: './main.js' }),
  config('after', { extra: './extra.js', main: './main.js' }),
]);
