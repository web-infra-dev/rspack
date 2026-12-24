import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'development',
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
      },
    ],
  },
  entry: {
    main: {
      import: ['./share.js', './entry1.js'],
    },
    secondMain: {
      import: ['./share.js', './entry2.js'],
    },
  },
  optimization: {
    splitChunks: {
      chunks: 'all',
      minSize: 10000,
      cacheGroups: {
        common: {
          name: false,
          chunks: 'all',
          test() {
            return true;
          },
        },
      },
    },
  },
  output: {
    filename: '[name].js',
    assetModuleFilename: '[name][ext]',
  },
});
