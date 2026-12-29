import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  optimization: { sideEffects: 'flag' },
  incremental: { optimizeDependencies: true },
});
