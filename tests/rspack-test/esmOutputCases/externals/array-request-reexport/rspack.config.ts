import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: {
    'fs-promises': ['module fs', 'promises'],
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /lib\.js$/, name: 'shared', enforce: true },
      },
    },
  },
});
