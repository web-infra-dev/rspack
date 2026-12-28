import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { bundle: './index.js', other: './other.js' },
  cache: false,
  incremental: true,
  devtool: 'source-map',
  optimization: { concatenateModules: true },
  output: {
    filename: '[name].js',
    compareBeforeEmit: false,
    hashDigest: 'base64',
  },
});
