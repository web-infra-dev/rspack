import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default [true, false].map((inlineExports) =>
  defineConfig({
    output: {
      chunkFilename: `[id].${inlineExports}.js`,
    },
    optimization: {
      usedExports: true,
      providedExports: true,
      inlineExports,
      concatenateModules: inlineExports,
      minimize: false,
    },
    plugins: [
      new rspack.DefinePlugin({
        __INLINE_EXPORTS__: JSON.stringify(inlineExports),
      }),
    ],
  }),
);
