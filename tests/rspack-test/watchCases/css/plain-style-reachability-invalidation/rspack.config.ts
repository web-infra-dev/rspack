import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'development',
  devtool: false,
  module: {
    rules: [
      {
        test: /(?:^|[\\/])leaf\.module\.css$/,
        type: 'css/module',
        parser: { exportType: 'style' },
      },
      {
        test: /(?:^|[\\/])mid\.module\.css$/,
        type: 'css/module',
      },
      {
        test: /(?:^|[\\/])parent\.css$/,
        type: 'css/auto',
      },
    ],
  },
});
