import { defineConfig } from '@rspack/cli';

export default defineConfig({
  module: {
    rules: [{ test: /(?:reexported|direct)-util\.js$/, sideEffects: false }],
  },
  optimization: {
    concatenateModules: true,
    minimize: true,
  },
});
