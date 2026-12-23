import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  optimization: {
    usedExports: true,
    sideEffects: false,
    concatenateModules: false,
    minimize: false,
  },
});
