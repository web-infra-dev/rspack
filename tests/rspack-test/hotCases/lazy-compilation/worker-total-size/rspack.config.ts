import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: { filename: 'main.js', chunkFilename: '[id].js' },
  lazyCompilation: { entries: false, imports: true },
  optimization: { chunkIds: 'total-size', splitChunks: false },
});
