import { defineConfig } from '@rspack/cli';
import { sharing } from '@rspack/core';

export default defineConfig({
  target: 'node',
  optimization: {
    splitChunks: {
      cacheGroups: {
        heavy: { test: /heavy\.js$/, name: 'heavy', enforce: true },
      },
    },
  },
  plugins: [
    new sharing.ConsumeSharedPlugin({
      consumes: {
        'demo-shared': { import: './fallback', requiredVersion: false },
      },
    }),
  ],
});
