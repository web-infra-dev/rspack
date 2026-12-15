import { defineConfig } from '@rspack/cli';

export default defineConfig({
  output: { filename: 'main.js', chunkFilename: '[id].js' },
  lazyCompilation: { entries: false, imports: true },
  optimization: { chunkIds: 'compact-hashed', splitChunks: false },
});
