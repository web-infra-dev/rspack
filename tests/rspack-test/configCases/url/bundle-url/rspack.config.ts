import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

const commonRules = [
  {
    test: /asset-only\.js$/,
    parser: {
      urlBundle: false,
    },
  },
  {
    test: /\.css$/,
    dependency: { not: 'url' },
    type: 'css',
    generator: {
      exportsOnly: false,
    },
  },
  {
    test: /raw\.js$/,
    type: 'asset/resource',
  },
  {
    test: /inline\.txt$/,
    type: 'asset/inline',
  },
];

export default defineConfig([
  {
    name: 'default',
    target: 'web',
    output: {
      filename: 'default/main.js',
      chunkFilename: 'default/chunks/[id].js',
      cssFilename: 'default/[name].css',
      cssChunkFilename: 'default/chunks/[id].css',
      assetModuleFilename: 'default/assets/[name][ext]',
      publicPath: 'https://test.cases/path/',
    },
    module: {
      parser: {
        javascript: {
          urlBundle: true,
        },
      },
      rules: commonRules,
    },
    plugins: [
      new DefinePlugin({
        CASE_PREFIX: JSON.stringify('default'),
      }),
    ],
  },
  {
    name: 'relative',
    target: 'web',
    output: {
      filename: 'relative/main.js',
      chunkFilename: 'relative/chunks/[id].js',
      cssFilename: 'relative/[name].css',
      cssChunkFilename: 'relative/chunks/[id].css',
      assetModuleFilename: 'relative/assets/[name][ext]',
      publicPath: 'https://test.cases/path/',
    },
    module: {
      parser: {
        javascript: {
          url: 'relative',
          urlBundle: true,
        },
      },
      rules: commonRules,
    },
    plugins: [
      new DefinePlugin({
        CASE_PREFIX: JSON.stringify('relative'),
      }),
    ],
  },
  {
    name: 'new-url-relative',
    entry: './entry-static.js',
    target: 'web',
    output: {
      module: true,
      filename: 'static/main.mjs',
      chunkFilename: 'static/chunks/[id].mjs',
      cssFilename: 'static/[name].css',
      cssChunkFilename: 'static/chunks/[id].css',
      assetModuleFilename: 'static/assets/[name][ext]',
      publicPath: 'auto',
    },
    module: {
      parser: {
        javascript: {
          url: 'new-url-relative',
          urlBundle: true,
        },
      },
      rules: commonRules,
    },
    plugins: [
      new DefinePlugin({
        CASE_PREFIX: JSON.stringify('static'),
      }),
    ],
  },
]);
