import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'async-node',
  devtool: false,
  entry: { main: ['./alias.js', './index.js'] },
  output: {
    filename: '[name].mjs',
    module: true,
    library: { type: 'modern-module' },
  },
  optimization: {
    minimize: false,
    runtimeChunk: 'single',
    splitChunks: {
      cacheGroups: {
        shared: { name: 'shared', test: /index\.js$/, enforce: true },
      },
    },
  },
});
