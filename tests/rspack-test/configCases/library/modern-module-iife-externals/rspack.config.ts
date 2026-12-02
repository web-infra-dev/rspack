import { defineConfig } from '@rspack/cli';

export default defineConfig({
  externals: { external: 'module external' },
  output: { library: { type: 'modern-module' }, iife: true },
  optimization: { minimize: false, runtimeChunk: false },
});
