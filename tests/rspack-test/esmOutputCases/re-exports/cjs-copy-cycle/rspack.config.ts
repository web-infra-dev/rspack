import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: ['./alias.js', './index.js'],
    wrapped: ['./index.js', './wrapped.js'],
    reversed: ['./wrapped.js', './index.js'],
    observed: ['./wrapped.js', './reader.js'],
  },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: {
          name: 'shared',
          test: /(index|reader)\.js$|\.cjs/,
          enforce: true,
        },
        factory: { name: 'factory', test: /wrapped\.js$/, enforce: true },
      },
    },
  },
});
