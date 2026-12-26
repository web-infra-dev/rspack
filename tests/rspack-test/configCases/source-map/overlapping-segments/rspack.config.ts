import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'node',
  devtool: 'source-map',
  // Both bundles render the same cached module, so one of them reads its source map from the cache.
  entry: {
    bundle0: './index.js',
    other: './other.js',
  },
  output: {
    filename: '[name].js',
  },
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
