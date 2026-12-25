import { defineConfig } from '@rspack/cli';

export default defineConfig({
  devtool: 'cheap-module-source-map',
  externals: { 'source-map': 'commonjs source-map' },
  module: {
    rules: [{ test: /mapped-.*\.js$/, loader: './loader.mjs' }],
  },
});
