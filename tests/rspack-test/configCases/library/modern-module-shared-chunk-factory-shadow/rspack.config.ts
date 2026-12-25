import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry: { a: './a.js', b: './b.js' },
  experiments: { runtimeMode: 'rspack' },
  output: {
    filename: '[name].mjs',
    library: { type: 'modern-module' },
  },
  optimization: { minimize: false, runtimeChunk: false },
});
