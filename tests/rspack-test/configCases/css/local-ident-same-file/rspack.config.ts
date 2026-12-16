import { defineConfig } from '@rspack/cli';
import { DefinePlugin, type Configuration } from '@rspack/core';

const getConfig = (
  mode: 'development' | 'production',
  localIdentName?: string,
  moduleIds?: 'named' | 'deterministic',
): Configuration => ({
  target: 'web',
  mode,
  devtool: false,
  optimization: moduleIds ? { moduleIds } : undefined,
  module: {
    generator: localIdentName
      ? {
          'css/auto': { localIdentName },
          'css/module': { localIdentName },
        }
      : undefined,
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
        oneOf: [
          {
            resourceQuery: /^\?inline$/,
            parser: { exportType: 'text' },
          },
        ],
      },
      {
        mimetype: 'text/css',
        type: 'css/module',
      },
      {
        resourceQuery: /^\?virtual-[ab]$/,
        type: 'css/module',
      },
    ],
  },
  plugins: [
    new DefinePlugin({
      SAME_NAMES: JSON.stringify(moduleIds !== 'deterministic'),
    }),
  ],
});

export default defineConfig([
  getConfig('development'),
  getConfig('production'),
  getConfig('development', '[hash]-[local]'),
  getConfig('development', '[id]-[local]', 'deterministic'),
]);
