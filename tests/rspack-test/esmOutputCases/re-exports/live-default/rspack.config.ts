import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    first: './first.js',
    second: './second.js',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { test: /counter\.js/, name: 'shared', enforce: true },
      },
    },
  },
});
