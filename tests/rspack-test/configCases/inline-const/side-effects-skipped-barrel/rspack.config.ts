import { defineConfig } from '@rspack/cli';

export default defineConfig(
  [true, false].map((concatenateModules, index) => ({
    entry: './index.js',
    output: { filename: `bundle.${index}.js` },
    optimization: {
      concatenateModules,
      inlineExports: true,
      minimize: false,
      sideEffects: true,
    },
  })),
);
