import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  optimization: {
    concatenateModules: false,
    minimize: false,
  },
  plugins: [
    new DefinePlugin({
      DESKTOP: false,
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
});
