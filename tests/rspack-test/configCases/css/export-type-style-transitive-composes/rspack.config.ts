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
          test: /(?:^|[\\/])(?:c|eo-style|plain-icss-style)\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'style' },
        },
        {
          test: /(?:^|[\\/])plain-icss-eo-style\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'style' },
          generator: { exportsOnly: true },
        },
        {
          test: /exports-only\.module\.css$/,
          type: 'css/module',
          generator: { exportsOnly: true },
        },
        {
          test: /(?:^|[\\/])(?:[ab]|plain-icss-mid|plain-icss-eo-mid)\.module\.css$/,
          type: 'css/module',
        },
        {
          test: /(?:^|[\\/])(?:plain-icss-parent|plain-icss-eo-parent|plain-icss-eo-leaf)\.css$/,
          type: 'css/auto',
        },
      ],
    },
  });

export default defineConfig([createConfig(false), createConfig(true)]);
