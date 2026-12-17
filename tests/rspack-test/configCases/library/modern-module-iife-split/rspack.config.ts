import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: { library: { type: 'modern-module' }, iife: true, asyncChunks: true },
  optimization: { minimize: false, runtimeChunk: false },
});
