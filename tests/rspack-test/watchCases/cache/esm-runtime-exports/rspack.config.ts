import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'development',
  cache: true,
  entry: './index.mjs',
  experiments: { runtimeMode: 'rspack' },
  output: {
    module: true,
    library: { type: 'modern-module' },
    filename: '[name].mjs',
  },
  optimization: { runtimeChunk: 'single' },
});
