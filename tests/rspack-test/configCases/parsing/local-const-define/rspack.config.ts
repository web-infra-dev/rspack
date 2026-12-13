import { defineConfig } from '@rspack/cli';
import { DefinePlugin } from '@rspack/core';

export default [true, false].map((usedExports) =>
  defineConfig({
    plugins: [new DefinePlugin({ undefined: JSON.stringify('val') })],
    optimization: { usedExports },
  }),
);
