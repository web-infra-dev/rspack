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
          ...(localIdentName
            ? []
            : [
                {
                  resourceQuery: /^\?hash-local(?:-regular)?$/,
                  generator: { localIdentName: '[local]-[hash]' },
                },
                {
                  resourceQuery: /^\?q$/,
                  resourceFragment: /^#f$/,
                  generator: {
                    localIdentName: '[file][query][fragment]__[local]',
                  },
                },
              ]),
          {},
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
      CHECK_EXTRA_TEMPLATES: JSON.stringify(!localIdentName),
    }),
  ],
});

export default defineConfig([
  getConfig('development'),
  getConfig('production'),
  getConfig('development', '[hash]-[local]'),
  getConfig('development', '[id]-[local]', 'deterministic'),
  getConfig('production', '[id]-[local]', 'named'),
]);
