import { defineConfig } from '@rspack/cli';
import { rspack, type Configuration } from '@rspack/core';

const baseConfig: Configuration = {
  target: 'web',
  devtool: false,
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
        parser: { exportType: 'text' },
      },
    ],
  },
};

export default defineConfig([
  {
    ...baseConfig,
    name: 'minimize-false',
    optimization: {
      minimize: false,
    },
  },
  {
    ...baseConfig,
    name: 'js-minimizer-only',
    optimization: {
      minimize: true,
      minimizer: [new rspack.SwcJsMinimizerRspackPlugin()],
    },
  },
]);
