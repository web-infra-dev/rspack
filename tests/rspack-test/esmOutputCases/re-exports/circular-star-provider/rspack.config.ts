import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: ['./alias.js', './index.js'] },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /index\.js$/, enforce: true },
      },
    },
  },
});
