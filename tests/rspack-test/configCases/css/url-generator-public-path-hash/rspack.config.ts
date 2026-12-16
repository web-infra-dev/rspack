import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  target: 'web',
  output: {
    assetModuleFilename: 'assets/[name][ext]',
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css',
      },
      {
        test: /\.svg$/,
        type: 'asset/resource',
        generator: {
          publicPath: '/cdn/[contenthash]/',
        },
      },
    ],
  },
});
