import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  devtool: false,
  optimization: {
    minimize: true,
  },
  module: {
    rules: [
      {
        test: /\.css$/,
        type: 'css/auto',
        parser: { exportType: 'text' },
      },
    ],
  },
});
