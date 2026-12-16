import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  node: {
    __dirname: false,
    __filename: false,
  },
  cache: {
    type: 'memory',
  },
  optimization: {
    minimize: false,
    sideEffects: false,
    concatenateModules: false,
  },
});
