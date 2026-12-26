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
    usedExports: true,
  },
  module: {
    rules: [
      {
        test: /sheet\.module\.css$/,
        type: 'css/module',
        parser: {
          exportType: 'css-style-sheet',
        },
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
      {
        test: /text-reexport\.module\.css$/,
        type: 'css/module',
        parser: {
          exportType: 'text',
        },
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
      {
        test: /(?:style-entry|nested-[ab]|composed-(?:used|unused))\.module\.css$/,
        type: 'css/module',
        parser: {
          exportType: 'style',
        },
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
      {
        test: /cycle\.module\.css$/,
        type: 'css/module',
        generator: {
          localIdentName: '[name]_[local]',
        },
      },
    ],
  },
});
