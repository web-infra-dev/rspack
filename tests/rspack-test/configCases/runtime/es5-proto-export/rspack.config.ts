import { defineConfig } from '@rspack/cli';

export default [false, true].map((concatenateModules, i) =>
  defineConfig({
    target: ['node', 'es5'],
    output: {
      filename: `bundle${i}.js`,
      environment: { computedProperty: false },
    },
    optimization: { concatenateModules, mangleExports: false },
  }),
);
