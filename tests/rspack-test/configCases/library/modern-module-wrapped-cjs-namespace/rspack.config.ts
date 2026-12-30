import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: { main: ['./index.js', './left.js', './right.js'] },
  output: {
    filename: '[name].mjs',
    module: true,
    library: { type: 'modern-module' },
  },
  optimization: {
    runtimeChunk: 'single',
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /right\.js$/, enforce: true },
      },
    },
  },
});
