import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  devtool: false,
  entry: {
    main: ['./alias.js', './index.js', './wrapped.js'],
    wrapped: ['./index.js', './wrapped.js'],
    reversed: ['./wrapped.js', './index.js'],
    observed: ['./wrapped.js', './reader.js'],
    late: './wrapped.js?late',
  },
  output: {
    filename: '[name].mjs',
    module: true,
    library: { type: 'modern-module' },
  },
  optimization: {
    runtimeChunk: 'single',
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
