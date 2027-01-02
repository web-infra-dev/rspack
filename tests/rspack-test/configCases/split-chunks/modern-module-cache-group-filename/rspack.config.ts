import { defineConfig } from '@rspack/cli';

export default defineConfig({
  entry: {
    main: './index.js',
  },
  output: {
    filename: '[name].js',
    module: true,
    library: {
      type: 'modern-module',
    },
  },
  optimization: {
    minimize: false,
    runtimeChunk: false,
    splitChunks: {
      chunks: 'all',
      minSize: 0,
      cacheGroups: {
        default: false,
        defaultVendors: false,
        a: {
          test: /a\.js$/,
          name: 'a',
          filename: '[name]-[contenthash:10].js',
          enforce: true,
        },
        b: {
          test: /b\.js$/,
          name: 'b',
          filename: '[name]-[contenthash:10].js',
          enforce: true,
        },
      },
    },
  },
});
