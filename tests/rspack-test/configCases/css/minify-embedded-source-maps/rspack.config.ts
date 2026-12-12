import { defineConfig } from '@rspack/cli';
import { rspack, type Configuration } from '@rspack/core';

const makeConfig = (
  devtool: 'inline-source-map' | 'inline-nosources-source-map' | 'source-map',
): Configuration => ({
  name: devtool,
  target: 'web',
  devtool,
  output: { pathinfo: false },
  optimization: {
    minimize: true,
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
        parser: { exportType: 'text' },
      },
      {
        test: /\.less$/,
        use: [
          {
            loader: 'less-loader',
            options: { sourceMap: true },
          },
        ],
        type: 'css/auto',
        parser: { exportType: 'text' },
      },
    ],
  },
  plugins: [
    new rspack.DefinePlugin({
      DEVTOOL: JSON.stringify(devtool),
    }),
  ],
});

export default defineConfig([
  makeConfig('inline-source-map'),
  makeConfig('inline-nosources-source-map'),
  makeConfig('source-map'),
]);
