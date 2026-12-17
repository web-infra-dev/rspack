import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: { library: { type: 'modern-module' }, iife: true },
  externalsType: 'global',
  externals: { external: { commonjs: 'external' } },
  optimization: { minimize: false, runtimeChunk: false },
});
