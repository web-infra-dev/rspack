import { defineConfig } from '@rspack/cli';
import { container, CssExtractRspackPlugin } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  devtool: false,
  target: 'web',
  externals: {
    fs: 'node-commonjs fs',
    path: 'node-commonjs path',
  },
  optimization: {
    minimize: false,
    splitChunks: {
      cacheGroups: {
        // Put all CSS in one chunk, so that the page loads one CSS file.
        styles: {
          name: 'styles',
          test: /\.css$/,
          chunks: 'all',
          enforce: true,
        },
      },
    },
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        use: [CssExtractRspackPlugin.loader, 'css-loader'],
        type: 'javascript/auto',
      },
    ],
  },
  plugins: [
    new CssExtractRspackPlugin(),
    new container.ModuleFederationPluginV1({
      name: 'app',
      shared: {
        'shared-a': { singleton: true },
        'shared-b': { singleton: true },
      },
    }),
  ],
});
