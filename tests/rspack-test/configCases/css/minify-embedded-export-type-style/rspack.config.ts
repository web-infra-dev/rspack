import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

const makeConfig = (concatenateModules: boolean): Configuration => ({
  name: concatenateModules ? 'concat' : 'no-concat',
  target: 'web',
  devtool: false,
  entry: ['./public-path.js', './index.js'],
  output: {
    publicPath: '/build-time/',
    assetModuleFilename: 'assets/[name][ext]',
  },
  optimization: {
    minimize: true,
    concatenateModules,
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css',
        parser: { exportType: 'style' },
        generator: { runtimePublicPath: true },
      },
      {
        test: /\.svg$/,
        type: 'asset/resource',
      },
    ],
  },
});

export default defineConfig([makeConfig(false), makeConfig(true)]);
