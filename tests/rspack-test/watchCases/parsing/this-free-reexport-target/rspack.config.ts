import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  cache: {
    type: 'memory',
  },
  optimization: {
    minimize: false,
    sideEffects: false,
    concatenateModules: false,
  },
});
