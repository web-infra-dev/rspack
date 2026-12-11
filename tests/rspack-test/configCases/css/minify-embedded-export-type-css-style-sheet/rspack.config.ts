import { defineConfig } from '@rspack/cli';
import type { Configuration } from '@rspack/core';

const makeConfig = (concatenateModules: boolean): Configuration => ({
  name: concatenateModules ? 'concat' : 'no-concat',
  target: 'web',
  devtool: false,
  optimization: {
    minimize: true,
    concatenateModules,
  },
  module: {
    rules: [
      {
        test: /style\.css$/,
        type: 'css/auto',
        parser: { exportType: 'css-style-sheet' },
      },
      {
        test: /\.css$/,
        type: 'css/auto',
      },
    ],
  },
});

export default defineConfig([makeConfig(false), makeConfig(true)]);
