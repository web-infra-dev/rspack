import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default defineConfig({
  plugins: [
    new DefinePlugin({
      DEBUG: false,
      'process.env.MODE': JSON.stringify('production'),
      'import.meta.env.DEV': false,
      RUN: 'helper()',
    }),
  ],
});
