import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: ['./a.cjs', './b.cjs'],
  output: {
    module: true,
    library: { type: 'modern-module' },
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /b\.cjs$/, name: 'shared', enforce: true },
      },
    },
  },
});
