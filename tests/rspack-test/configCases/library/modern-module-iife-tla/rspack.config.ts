import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: { library: { type: 'modern-module' }, iife: true },
  optimization: { minimize: false, runtimeChunk: false },
});
