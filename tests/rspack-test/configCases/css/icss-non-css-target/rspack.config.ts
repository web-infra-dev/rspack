import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'development',
  devtool: false,
  output: {
    filename: '[name].js',
    cssFilename: '[name].css',
  },
  optimization: {
    concatenateModules: false,
    runtimeChunk: 'single',
  },
  module: {
    rules: [
      {
        test: /\.module\.css$/,
        type: 'css/module',
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
    ],
  },
});
