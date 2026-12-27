import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
    library: ['./library.js', './alias.js'],
    data: './data.js',
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /library\.js$/, enforce: true },
      },
    },
  },
});
