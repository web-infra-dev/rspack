import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry: { a: './a', b: './b' },
  output: { filename: '[name].js' },
  optimization: {
    concatenateModules: false,
    inlineExports: false,
    minimize: false,
    sideEffects: 'flag',
    splitChunks: {
      chunks: 'all',
      cacheGroups: {
        shared: {
          name: 'shared',
          minChunks: 2,
          usedExports: false,
          enforce: true,
        },
      },
    },
  },
});
