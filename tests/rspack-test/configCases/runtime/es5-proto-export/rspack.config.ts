import { defineConfig } from '@rspack/cli';
import { ProvidePlugin } from '@rspack/core';

export default [false, true].map((concatenateModules, i) =>
  defineConfig({
    target: ['node', 'es5'],
    plugins: [new ProvidePlugin({ Object: './provided.cjs' })],
    output: {
      filename: `bundle${i}.js`,
      environment: { computedProperty: false },
    },
    optimization: { concatenateModules, mangleExports: false },
  }),
);
