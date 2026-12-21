import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: ['./index.js', './alias.js'], other: './other.cjs' },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: {
          test: /(?:index\.js|shared\.js|other\.cjs)$/,
          name: 'shared',
          enforce: true,
        },
      },
    },
  },
});
