import { defineConfig } from '@rspack/cli';

export default defineConfig({
  devtool: 'source-map',
  externals: ['source-map'],
  externalsType: 'commonjs',
  module: {
    rules: [{ test: /vendor\.js$/, loader: 'builtin:swc-loader' }],
  },
});
