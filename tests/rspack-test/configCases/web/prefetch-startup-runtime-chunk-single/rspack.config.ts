import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    a: './a',
    b: './b',
  },
  target: 'web',
  output: {
    filename: '[name].js',
    chunkFilename: '[name].js',
  },
  optimization: {
    chunkIds: 'named',
    runtimeChunk: 'single',
  },
});
