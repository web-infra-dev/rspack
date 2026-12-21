import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'web',
  entry: {
    main: './index.js',
    other: './other.js',
  },
  output: {
    filename: '[name].js',
    chunkFilename: 'chunks/[name].js',
    cssFilename: '[name].css',
    cssChunkFilename: 'chunks/[name].css',
    assetModuleFilename: 'assets/[name][ext]',
    publicPath: 'https://test.cases/path/',
  },
  module: {
    parser: {
      javascript: {
        urlBundle: true,
      },
    },
  },
  optimization: {
    minimize: false,
    usedExports: true,
    innerGraph: true,
    sideEffects: true,
    splitChunks: {
      chunks: 'all',
      minSize: 0,
      cacheGroups: {
        shared: {
          test: /shared-value\.js$/,
          name: 'shared-value',
          enforce: true,
        },
      },
    },
  },
});
