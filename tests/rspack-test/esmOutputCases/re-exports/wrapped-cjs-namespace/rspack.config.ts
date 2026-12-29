import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: ['./index.js', './left.js', './right.js'] },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /right\.js$/, enforce: true },
      },
    },
  },
});
