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
          test: /(?:^|[\\/])cond-child\.module\.css$/,
          type: 'css/module',
          parser: { exportType: 'style' },
        },
        {
          test: /(?:^|[\\/])plain-child\.css$/,
          type: 'css/auto',
          parser: { exportType: 'style' },
        },
        {
          test: /(?:^|[\\/])cond-parent\.module\.css$/,
          type: 'css/module',
        },
        {
          test: /(?:^|[\\/])plain-parent\.css$/,
          type: 'css/auto',
        },
      ],
    },
  });

export default defineConfig([createConfig(false), createConfig(true)]);
