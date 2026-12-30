import { defineConfig } from '@rspack/cli';

const config = (concatenateModules: boolean, i: number) =>
  defineConfig({
    mode: 'production',
    output: {
      filename: `bundle${i}.js`,
    },
    optimization: {
      concatenateModules,
      minimize: false,
    },
  });

export default [true, false].map((concatenateModules, i) =>
  config(concatenateModules, i),
);
