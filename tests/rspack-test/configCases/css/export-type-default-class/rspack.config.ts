import { defineConfig } from '@rspack/cli';

const createConfig = (concat: boolean) =>
  defineConfig({
    target: 'web',
    mode: 'development',
    devtool: false,
    optimization: {
      concatenateModules: concat,
      mangleExports: concat,
      usedExports: concat,
    },
    module: {
      rules: [
        {
          test: /text\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'text' },
        },
        {
          test: /sheet\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'css-style-sheet' },
        },
        {
          test: /cjs-default-only\.module\.css$/,
          type: 'css/module',
          generator: { esModule: false },
          parser: { exportType: 'text', namedExports: false },
        },
      ],
    },
  });

export default defineConfig([createConfig(false), createConfig(true)]);
