import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [true, false].map((inlineExports) =>
  defineConfig({
    plugins: [new DefinePlugin({ MISSING_KEY: JSON.stringify('missing') })],
    output: {
      chunkFilename: `[id].${inlineExports}.js`,
    },
    optimization: {
      usedExports: true,
      providedExports: true,
      inlineExports,
      concatenateModules: inlineExports,
      mangleExports: 'size',
      minimize: false,
    },
  }),
);
