import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default defineConfig(
  [true, false].map((inlineExports) => ({
    mode: 'production',
    optimization: {
      concatenateModules: false,
      inlineExports,
      minimize: false,
    },
    plugins: [
      new DefinePlugin({
        DESKTOP: false,
        FOLD_LOCAL_BOOLEANS: inlineExports,
        WRITE_FLAG: '(flag = true)',
      }),
    ],
    module: {
      rules: [
        {
          test: /unused\.js$/,
          sideEffects: false,
        },
        {
          test: /effect\.js$/,
          sideEffects: true,
        },
      ],
    },
  })),
);
