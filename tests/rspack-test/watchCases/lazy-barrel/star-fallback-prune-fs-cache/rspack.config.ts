import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  devtool: false,
  cache: {
    type: 'persistent',
  },
  optimization: {
    sideEffects: true,
    providedExports: true,
    usedExports: true,
    concatenateModules: false,
    minimize: false,
  },
});
