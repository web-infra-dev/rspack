import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  output: {
    filename: '[name].js',
    chunkFilename: '[name].js',
  },
  module: {
    rules: [{ test: /\.css$/, type: 'css' }],
  },
});
