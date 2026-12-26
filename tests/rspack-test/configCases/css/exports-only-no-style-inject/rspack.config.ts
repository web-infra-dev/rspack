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
        test: /(?:^|[\\/])style\.module\.css$/,
        type: 'css/module',
        parser: {
          exportType: 'style',
        },
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
      {
        test: /exports-only\.module\.css$/,
        type: 'css/module',
        generator: {
          exportsOnly: true,
          localIdentName: '[name]_[local]',
        },
      },
      {
        test: /direct-style-exports-only\.module\.css$/,
        type: 'css/module',
        parser: {
          exportType: 'style',
        },
        generator: {
          exportsOnly: true,
          localIdentName: '[name]_[local]',
        },
      },
    ],
  },
});
