import { defineConfig } from '@rspack/cli';
import { CssExtractRspackPlugin } from '@rspack/core';

export default defineConfig([
  {
    target: 'web',
    output: {
      chunkFilename: 'native/[id].js',
      cssChunkFilename: 'native/[id].[contenthash].css',
    },
    optimization: { chunkIds: 'natural' },
    module: {
      rules: [{ test: /\.css$/, type: 'css/auto' }],
    },
  },
  {
    target: 'web',
    output: { chunkFilename: 'extract/[id].js' },
    optimization: { chunkIds: 'natural' },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'javascript/auto',
          use: [CssExtractRspackPlugin.loader, 'css-loader'],
        },
      ],
    },
    plugins: [
      new CssExtractRspackPlugin({
        chunkFilename: 'extract/[id].[contenthash].css',
      }),
    ],
  },
]);
