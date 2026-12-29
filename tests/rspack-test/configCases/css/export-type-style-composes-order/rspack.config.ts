import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [false, true].map((concatenateModules) => ({
    target: 'web',
    mode: 'development',
    devtool: false,
    optimization: {
      concatenateModules,
      minimize: false,
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/module',
          parser: {
            exportType: 'style',
          },
          generator: {
            localIdentName: '[local]',
          },
        },
        {
          test: /\.js$/,
          type: 'javascript/auto',
        },
      ],
    },
  })),
);
