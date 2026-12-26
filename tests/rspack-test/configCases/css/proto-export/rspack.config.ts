import { defineConfig } from '@rspack/cli';

const createConfig = (computedProperty: boolean) =>
  defineConfig({
    target: 'web',
    mode: 'production',
    devtool: false,
    output: {
      environment: {
        computedProperty,
      },
    },
    optimization: {
      concatenateModules: false,
      minimize: false,
      mangleExports: false,
    },
    module: {
      rules: [
        {
          test: /(style|cycle)\.module\.css$/,
          type: 'css/auto',
          parser: {
            namedExports: false,
          },
          generator: {
            exportsOnly: true,
            esModule: true,
            localIdentName: '[name]_[local]',
          },
        },
        {
          test: /(text|sheet-reexport)\.module\.css$/,
          type: 'css/module',
          parser: {
            exportType: 'text',
          },
          generator: {
            esModule: true,
            localIdentName: '[name]_[local]',
          },
        },
        {
          test: /sheet\.module\.css$/,
          type: 'css/module',
          parser: {
            exportType: 'css-style-sheet',
          },
          generator: {
            esModule: true,
            localIdentName: '[name]_[local]',
          },
        },
      ],
    },
  });

export default [createConfig(true), createConfig(false)];
