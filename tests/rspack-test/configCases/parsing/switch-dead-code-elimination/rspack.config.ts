import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  entry: './index.js',
  optimization: {
    minimize: false,
  },
  plugins: [
    new DefinePlugin({
      SWITCH_DISCRIMINANT: '1',
    }),
  ],
});
