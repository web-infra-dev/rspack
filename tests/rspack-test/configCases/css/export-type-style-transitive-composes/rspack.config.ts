import { defineConfig } from '@rspack/cli';

const createConfig = (prod: boolean) =>
  defineConfig({
    target: 'web',
    mode: 'development',
    devtool: false,
    optimization: {
      usedExports: prod,
      concatenateModules: prod,
    },
    module: {
      rules: [
        {
          test: /(?:^|[\\/])(?:c|used-style|eo-style)\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'style' },
        },
        {
          test: /exports-only\.module\.css$/,
          type: 'css/module',
          generator: { exportsOnly: true },
        },
        {
          test: /(?:^|[\\/])[ab]\.module\.css$/,
          type: 'css/module',
        },
      ],
    },
  });

export default defineConfig([createConfig(false), createConfig(true)]);
