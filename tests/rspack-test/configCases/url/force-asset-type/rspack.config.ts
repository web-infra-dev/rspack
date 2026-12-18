import { defineConfig } from '@rspack/cli';

export default defineConfig([
  {
    name: 'default',
    target: 'web',
    output: {
      assetModuleFilename: 'assets/[name][ext]',
      publicPath: 'https://test.cases/path/',
    },
    module: {
      rules: [
        {
          test: /\.css$/,
          type: 'css',
          generator: {
            exportsOnly: false,
          },
        },
        {
          test: /\.txt$/,
          type: 'asset/source',
        },
        {
          test: /\.svg$/,
          type: 'asset/inline',
        },
        {
          test: /\.png$/,
          type: 'asset/resource',
          generator: {
            filename: 'images/[name][ext]',
          },
        },
      ],
    },
  },
  {
    name: 'new-url-relative',
    entry: './entry-relative.js',
    target: 'web',
    output: {
      assetModuleFilename: 'assets/[name][ext]',
      publicPath: 'auto',
      module: true,
    },
    module: {
      parser: {
        javascript: {
          url: 'new-url-relative',
        },
      },
      rules: [
        {
          test: /\.css$/,
          type: 'css',
          generator: {
            exportsOnly: false,
          },
        },
        {
          test: /\.txt$/,
          type: 'asset/source',
        },
        {
          test: /\.png$/,
          type: 'asset/resource',
          generator: {
            filename: 'images/[name][ext]',
          },
        },
      ],
    },
  },
]);
