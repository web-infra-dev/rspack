import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default defineConfig({
  mode: 'production',
  optimization: {
    minimize: true,
  },
  plugins: [
    new DefinePlugin({
      DEFINED: { a: '"A"', b: '"B"', other: 'globalThis.definedCalls++' },
    }),
  ],
});
