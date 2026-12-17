import { defineConfig } from '@rspack/cli';

const config = (
  index: number,
  { concatenateModules }: { concatenateModules: boolean },
) =>
  defineConfig({
    mode: 'production',
    entry: './index.js',
    output: {
      filename: `bundle.${index}.js`,
    },
    module: {
      parser: {
        javascript: {
          strictThisContextOnImports: true,
        },
      },
    },
    optimization: {
      concatenateModules,
      minimize: false,
    },
  });

export default [
  config(0, { concatenateModules: true }),
  config(1, { concatenateModules: false }),
];
