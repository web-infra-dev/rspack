import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  devtool: 'source-map',
  externals: {
    'source-map': 'commonjs source-map',
  },
  module: {
    rules: [
      {
        test: /mapped\.js$/,
        loader: './loader.mjs',
      },
    ],
  },
});
