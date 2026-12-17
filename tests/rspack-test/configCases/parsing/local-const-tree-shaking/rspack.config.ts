import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [true, false].map((inlineExports) =>
  defineConfig({
    plugins: [new DefinePlugin({ ALIAS: 'WithReceiver' })],
    optimization: {
      usedExports: true,
      inlineExports,
      concatenateModules: inlineExports,
      mangleExports: 'size',
      minimize: false,
    },
  }),
);
