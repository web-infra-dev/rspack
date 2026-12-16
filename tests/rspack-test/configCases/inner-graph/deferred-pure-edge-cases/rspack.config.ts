import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  output: { filename: 'main.js' },
  experiments: { pureFunctions: true },
  module: {
    rules: [
      { test: /dep-direct\.js$/, parser: { pureFunctions: ['pureDirect'] } },
      {
        test: /dep-default-export\.js$/,
        parser: { pureFunctions: ['default'] },
      },
      {
        test: /dep-reexport\.js$/,
        parser: { pureFunctions: ['pureReexport'] },
      },
      { test: /dep-star\.js$/, parser: { pureFunctions: ['pureStar'] } },
      { test: /dep-all-pure-a\.js$/, parser: { pureFunctions: ['pureAllA'] } },
      { test: /dep-all-pure-b\.js$/, parser: { pureFunctions: ['pureAllB'] } },
      { test: /dep-mixed-a\.js$/, parser: { pureFunctions: ['pureMixedA'] } },
    ],
  },
  optimization: {
    sideEffects: true,
    innerGraph: true,
    usedExports: true,
    concatenateModules: false,
    minimize: false,
  },
});
