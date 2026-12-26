import { defineConfig } from '@rspack/cli';

const createConfig = (computedProperty?: boolean) =>
  defineConfig({
    target: 'node',
    mode: 'production',
    devtool: false,
    output:
      computedProperty === undefined
        ? undefined
        : {
            environment: {
              computedProperty,
            },
          },
    optimization: {
      concatenateModules: true,
      minimize: false,
      usedExports: true,
    },
    module: {
      rules: [
        {
          test: /\.module\.css$/,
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
      ],
    },
  });

export default [createConfig(), createConfig(false)];
