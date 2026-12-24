import { defineConfig } from '@rspack/cli';

export default [false, true].map((concatenateModules) =>
  defineConfig({
    mode: 'production',
    node: { __filename: false },
    output: {
      filename: concatenateModules ? 'concatenated.js' : 'bundle.js',
    },
    cache: { type: 'memory' },
    optimization: {
      minimize: false,
      sideEffects: false,
      concatenateModules,
    },
  }),
);
