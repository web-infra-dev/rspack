import { defineConfig } from '@rspack/cli';

export default defineConfig({
  mode: 'production',
  target: 'node',
  entry: { a: './a.js', b: './b.js', c: './c.js' },
  output: {
    filename: '[name].mjs',
    library: { type: 'modern-module' },
  },
  optimization: { minimize: false, runtimeChunk: false },
});
