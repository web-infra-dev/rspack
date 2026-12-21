import { defineConfig } from '@rspack/cli';

export default defineConfig([
  {
    mode: 'production',
    target: 'web',
    devtool: false,
    optimization: {
      minimize: false,
    },
    entry: {
      main: './entry.css',
      'entry-module': './entry.module.css',
      'cjs-css': './cjs-entry.js',
      'eval-css': './eval-entry.js',
      verify: './verify.js',
    },
    output: {
      filename: '[name].js',
      cssFilename: '[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
          parser: {
            exportType: 'link',
          },
        },
      ],
    },
  },
  {
    mode: 'production',
    target: 'web',
    devtool: false,
    optimization: {
      minimize: false,
    },
    entry: {
      'exports-only': './entry.css',
      'verify-exports-only': './verify-exports-only.js',
    },
    output: {
      filename: '[name].js',
      cssFilename: '[name].css',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css/auto',
          generator: {
            exportsOnly: true,
          },
        },
      ],
    },
  },
]);
