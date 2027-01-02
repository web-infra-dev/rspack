import { defineConfig } from '@rspack/cli';
import { rspack } from '@rspack/core';

export default defineConfig({
  context: import.meta.dirname,
  entry: './src/index.js',
  mode: 'development',
  devtool: false,
  stats: 'none',
  lazyCompilation: { entries: false, imports: true },
  optimization: {
    splitChunks: {
      chunks: 'async',
      minSize: 0,
      cacheGroups: {
        defaultVendors: {
          test: /[\\/]vendor[\\/]/,
          priority: -10,
          reuseExistingChunk: true,
        },
      },
    },
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'javascript/auto',
        use: [rspack.CssExtractRspackPlugin.loader, 'css-loader'],
      },
    ],
  },
  plugins: [new rspack.HtmlRspackPlugin(), new rspack.CssExtractRspackPlugin()],
  devServer: { hot: true },
});
