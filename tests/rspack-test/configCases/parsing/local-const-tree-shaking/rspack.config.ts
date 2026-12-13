import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [true, false].map((inlineExports) =>
  defineConfig({
    plugins: [new DefinePlugin({ MISSING_KEY: JSON.stringify('missing') })],
    // Dynamic import.meta keys in the RSC layer must not implicitly import React.
    module: {
      rules: [{ test: /meta\.js$/, layer: 'react-server-components' }],
    },
    resolve: { alias: { react: './unexpected-react-dependency' } },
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
