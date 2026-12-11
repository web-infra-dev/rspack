import { defineConfig } from '@rspack/cli';
import { rspack, type Configuration } from '@rspack/core';

const makeConfig = (
  name: string,
  optimization: Configuration['optimization'],
  pruneUnusedTarget: boolean,
): Configuration => ({
  name,
  target: 'web',
  devtool: false,
  optimization,
  module: {
    rules: [
      {
        test: /\.css$/,
        resourceQuery: /inline/,
        type: 'css/auto',
        parser: { exportType: 'text' },
      },
      {
        test: /(?:style|mod\.module)\.css$/,
        type: 'css/auto',
        parser: { exportType: 'text' },
        generator: { localIdentName: '[name]-[local]' },
      },
      {
        test: /\.css$/,
        type: 'css/auto',
      },
    ],
  },
  plugins: [
    new rspack.DefinePlugin({
      PRUNE_UNUSED_TARGET: JSON.stringify(pruneUnusedTarget),
    }),
  ],
});

export default defineConfig([
  makeConfig(
    'default-no-concat',
    { minimize: true, concatenateModules: false },
    false,
  ),
  makeConfig(
    'default-concat',
    { minimize: true, concatenateModules: true },
    false,
  ),
  makeConfig(
    'custom-options-and-asset-exclude',
    {
      minimize: true,
      concatenateModules: false,
      minimizer: [
        new rspack.LightningCssMinimizerRspackPlugin({
          test: /\.only-assets$/,
          exclude: /\.css$/,
          minimizerOptions: {
            unusedSymbols: ['unused-target'],
          },
        }),
      ],
    },
    true,
  ),
]);
