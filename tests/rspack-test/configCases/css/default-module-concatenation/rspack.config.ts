import { defineConfig } from '@rspack/cli';

export default defineConfig({
  target: 'web',
  mode: 'production',
  optimization: {
    minimize: false,
  },
  module: {
    rules: [
      { test: /base\.css$/, type: 'css/module' },
      { test: /\.module\.css$/, type: 'css/auto' },
    ],
  },
});
