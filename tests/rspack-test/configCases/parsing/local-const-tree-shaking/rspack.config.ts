import { defineConfig } from '@rspack/cli';

export default [true, false].map((inlineExports) =>
  defineConfig({
    optimization: {
      usedExports: true,
      inlineExports,
      concatenateModules: inlineExports,
      mangleExports: 'size',
      minimize: false,
    },
  }),
);
