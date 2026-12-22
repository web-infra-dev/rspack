import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  cache: { type: 'memory' },
  optimization: {
    concatenateModules: false,
    inlineExports: false,
    minimize: false,
    sideEffects: false,
  },
});
