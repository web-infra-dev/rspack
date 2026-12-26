import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [{ test: /-util\.js$/, sideEffects: false }],
  },
  optimization: {
    concatenateModules: true,
    minimize: true,
  },
});
