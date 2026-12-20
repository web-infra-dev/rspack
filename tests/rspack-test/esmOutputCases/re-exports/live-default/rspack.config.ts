import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    first: './shared.js?first',
    second: './shared.js?second',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /shared\.js/, name: 'shared', enforce: true },
      },
    },
  },
});
