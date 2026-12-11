import { defineConfig } from '@rspack/cli';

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
      mangleExports: 'size',
      minimize: false,
    },
  }),
);
